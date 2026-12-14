//! The Docker runtime against a real engine: runners launched as
//! `busybox` containers that sleep, which is enough to see them created,
//! listed, stopped, started and removed the way runners would be, or
//! that write lines, to see their logs read and followed.
//!
//! The tests that need an engine are ignored unless asked for:
//! `cargo test -p swarm-docker -- --include-ignored`.

use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixListener;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bollard::Docker;
use bollard::models::RestartPolicyNameEnum;
use bollard::query_parameters::InspectContainerOptions;
use futures_util::{StreamExt, TryStreamExt};
use swarm_application::ports::{
    EnvironmentVariable, LaunchSpec, LogRead, RestartPolicy, RunnerRuntime, RuntimeError,
};
use swarm_application::{FollowedLine, FollowedLines, RunnerImages, RunnerService};
use swarm_docker::{DockerRuntime, EngineSocket, GpuDevices};
use swarm_domain::{
    CpuLimit, EngineAccess, Forge, GpuAccess, ImageReference, LogLine, LogStream, LogTail, LogTime,
    MemoryLimit, Runner, RunnerDefinition, RunnerId, RunnerLabels, RunnerLifecycle, RunnerLimits,
    RunnerName, RunnerScope, RunnerStatus,
};

const IMAGE: &str = "busybox:1.37";

fn runtime() -> DockerRuntime {
    DockerRuntime::connect().unwrap().with_stop_timeout(5)
}

fn definition(name: &str) -> RunnerDefinition {
    RunnerDefinition::new(
        RunnerId::generate(),
        Forge::GitHub,
        RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
        RunnerName::new(name).unwrap(),
        RunnerLabels::parse_comma_separated("integration-test").unwrap(),
        RunnerLifecycle::Persistent,
    )
}

fn sleeping() -> LaunchSpec {
    LaunchSpec {
        image: ImageReference::new(IMAGE).unwrap(),
        command: vec!["sleep".to_owned(), "300".to_owned()],
        environment: vec![
            EnvironmentVariable::plain("RUNNER_NAME", "builder"),
            EnvironmentVariable::secret("RUNNER_TOKEN", "AESOHC2S"),
        ],
        restart: RestartPolicy::UnlessStopped,
    }
}

/// Removes a test's container when the test ends, passed or not, with the
/// Docker CLI, as a drop cannot wait on the runtime.
struct Removed(RunnerId);

impl Drop for Removed {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "--force", &format!("git-runner-swarm-{}", self.0)])
            .output();
    }
}

/// A runner launched for a test, removed when the test ends.
async fn launched(runtime: &DockerRuntime, name: &str) -> (RunnerDefinition, Removed) {
    let definition = definition(name);
    let removed = Removed(definition.id());
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();
    runtime.launch(&definition, &sleeping()).await.unwrap();
    (definition, removed)
}

async fn status(runtime: &DockerRuntime, id: RunnerId) -> RunnerStatus {
    runtime.find(id).await.unwrap().unwrap().status()
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn pulls_an_image_and_refuses_one_that_does_not_exist() {
    let runtime = runtime();

    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();
    let missing =
        ImageReference::new("ghcr.io/otsobide/git-runner-swarm-no-such-image:never").unwrap();
    let error = runtime.ensure_image(&missing).await.unwrap_err();

    assert!(matches!(error, RuntimeError::ImageUnavailable { image, .. } if image == missing));
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn launches_a_runner_running_and_lists_it() {
    let runtime = runtime();

    let (definition, _removed) = launched(&runtime, "launched").await;

    let runner = runtime.find(definition.id()).await.unwrap().unwrap();
    assert_eq!(runner.definition(), &definition);
    assert_eq!(runner.image().as_str(), IMAGE);
    assert_eq!(runner.status(), RunnerStatus::Running);
    let listed = runtime.list().await.unwrap();
    assert!(listed.iter().any(|runner| runner.id() == definition.id()));
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn starts_the_container_as_the_spec_says() {
    let runtime = runtime();
    let (definition, _removed) = launched(&runtime, "as-specified").await;

    let container = Docker::connect_with_defaults()
        .unwrap()
        .inspect_container(
            &format!("git-runner-swarm-{}", definition.id()),
            None::<InspectContainerOptions>,
        )
        .await
        .unwrap();

    let config = container.config.unwrap();
    let environment = config.env.unwrap();
    assert!(environment.contains(&"RUNNER_NAME=builder".to_owned()));
    assert!(environment.contains(&"RUNNER_TOKEN=AESOHC2S".to_owned()));
    assert_eq!(config.cmd.unwrap(), ["sleep", "300"]);
    assert_eq!(
        config
            .labels
            .unwrap()
            .get("git-runner-swarm.managed")
            .map(String::as_str),
        Some("true")
    );
    let host = container.host_config.unwrap();
    assert_eq!(host.init, Some(true));
    assert_eq!(
        host.restart_policy.unwrap().name,
        Some(RestartPolicyNameEnum::UNLESS_STOPPED)
    );
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn limits_the_container_as_the_runner_asks_and_reads_the_limits_back() {
    let runtime = runtime();
    let limits = RunnerLimits::new(
        Some(CpuLimit::parse("0.5").unwrap()),
        Some(MemoryLimit::parse("64m").unwrap()),
    );
    let definition = definition("limited").with_limits(limits);
    let _removed = Removed(definition.id());
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();
    runtime.launch(&definition, &sleeping()).await.unwrap();

    let host = Docker::connect_with_defaults()
        .unwrap()
        .inspect_container(
            &format!("git-runner-swarm-{}", definition.id()),
            None::<InspectContainerOptions>,
        )
        .await
        .unwrap()
        .host_config
        .unwrap();

    assert_eq!(host.nano_cpus, Some(500_000_000));
    assert_eq!(host.memory, Some(64 * 1024 * 1024));
    let found = runtime.find(definition.id()).await.unwrap().unwrap();
    assert_eq!(found.definition().limits(), limits);
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn gives_the_engine_to_a_runner_that_asks_for_it() {
    let runtime =
        runtime().with_engine_socket(EngineSocket::new("/var/run/docker.sock", Some(4242)));
    let definition = definition("given-the-engine").with_engine_access(EngineAccess::Host);
    let _removed = Removed(definition.id());
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();
    runtime.launch(&definition, &sleeping()).await.unwrap();

    let host = Docker::connect_with_defaults()
        .unwrap()
        .inspect_container(
            &format!("git-runner-swarm-{}", definition.id()),
            None::<InspectContainerOptions>,
        )
        .await
        .unwrap()
        .host_config
        .unwrap();

    assert_eq!(
        host.binds,
        Some(vec!["/var/run/docker.sock:/var/run/docker.sock".to_owned()])
    );
    assert_eq!(host.group_add, Some(vec!["4242".to_owned()]));
    let found = runtime.find(definition.id()).await.unwrap().unwrap();
    assert_eq!(found.definition().engine_access(), EngineAccess::Host);
}

/// The names of the containers there are, running or not.
fn containers() -> Vec<String> {
    let listed = Command::new("docker")
        .args(["ps", "--all", "--format", "{{.Names}}"])
        .output()
        .unwrap();
    String::from_utf8(listed.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn gives_the_gpus_and_their_groups_to_a_runner_that_asks_for_them() {
    // `/dev/null` stands for a GPU: every host has it, and it is a device
    // file a container can be given like any other.
    let runtime = runtime().with_gpus(GpuDevices::parse("/dev/null").unwrap());
    let definition = definition("given-the-gpus").with_gpu_access(GpuAccess::Host);
    let _removed = Removed(definition.id());
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();
    runtime.launch(&definition, &sleeping()).await.unwrap();

    let host = Docker::connect_with_defaults()
        .unwrap()
        .inspect_container(
            &format!("git-runner-swarm-{}", definition.id()),
            None::<InspectContainerOptions>,
        )
        .await
        .unwrap()
        .host_config
        .unwrap();

    let devices = host.devices.unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].path_on_host.as_deref(), Some("/dev/null"));
    let group = std::fs::metadata("/dev/null").unwrap().gid();
    assert_eq!(host.group_add, Some(vec![group.to_string()]));
    let found = runtime.find(definition.id()).await.unwrap().unwrap();
    assert_eq!(found.definition().gpu_access(), GpuAccess::Host);
    assert!(
        !containers()
            .iter()
            .any(|name| name.contains(&format!("gpu-probe-{}", definition.id()))),
        "the probe is left behind"
    );
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn refuses_to_launch_a_runner_given_gpus_the_host_does_not_have() {
    let runtime = runtime().with_gpus(GpuDevices::parse("/dev/no-such-gpu").unwrap());
    let definition = definition("given-no-gpu").with_gpu_access(GpuAccess::Host);
    let _removed = Removed(definition.id());
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();

    let error = runtime.launch(&definition, &sleeping()).await.unwrap_err();

    let RuntimeError::Failed(message) = error else {
        panic!("not a failure to launch: {error:?}");
    };
    assert!(
        message.starts_with("could not give the runner the host's GPUs (/dev/no-such-gpu): "),
        "{message}"
    );
    assert!(message.contains("no such file or directory"), "{message}");
    assert_eq!(runtime.find(definition.id()).await.unwrap(), None);
    assert!(
        !containers()
            .iter()
            .any(|name| name.contains(&definition.id().to_string())),
        "a container is left behind"
    );
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn reads_the_latest_lines_a_runner_logged() {
    let runtime = runtime();
    let definition = definition("logging");
    let _removed = Removed(definition.id());
    let mut spec = sleeping();
    // Docker logs each output on its own, so lines written to both at
    // once may be logged in either order: a second apart, they are not.
    spec.command = [
        "sh",
        "-c",
        "echo oops >&2; sleep 1; echo one; echo two; exec sleep 300",
    ]
    .map(str::to_owned)
    .to_vec();
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();
    runtime.launch(&definition, &spec).await.unwrap();

    let mut written = Vec::new();
    for _ in 0..50 {
        written = runtime
            .logs(definition.id(), LogTail::new(3).unwrap())
            .await
            .unwrap();
        if written.len() == 3 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let latest = runtime
        .logs(definition.id(), LogTail::new(2).unwrap())
        .await
        .unwrap();

    assert_eq!(
        untimed(&written),
        [
            LogLine::new(LogStream::Err, "oops"),
            LogLine::new(LogStream::Out, "one"),
            LogLine::new(LogStream::Out, "two"),
        ]
    );
    assert_eq!(
        untimed(&latest),
        [
            LogLine::new(LogStream::Out, "one"),
            LogLine::new(LogStream::Out, "two"),
        ]
    );
    let times: Vec<LogTime> = written.iter().filter_map(LogLine::time).collect();
    assert_eq!(times.len(), 3, "a line has no time: {written:?}");
    assert!(times.is_sorted(), "{times:?}");
    assert!(matches!(
        runtime.logs(RunnerId::generate(), LogTail::default()).await,
        Err(RuntimeError::NotFound(_))
    ));
}

/// The lines, without their times, which no test can know beforehand.
fn untimed(lines: &[LogLine]) -> Vec<LogLine> {
    lines
        .iter()
        .map(|line| LogLine::new(line.stream(), line.text()))
        .collect()
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn reads_a_line_docker_logged_in_parts_as_the_one_line_it_is() {
    let runtime = runtime();
    let definition = definition("long-lines");
    let _removed = Removed(definition.id());
    let mut spec = sleeping();
    // Docker logs a line longer than 16 KiB in parts.
    spec.command = [
        "sh",
        "-c",
        "head -c 40000 /dev/zero | tr '\\000' a; echo; echo after; exec sleep 300",
    ]
    .map(str::to_owned)
    .to_vec();
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();
    runtime.launch(&definition, &spec).await.unwrap();

    let mut written = Vec::new();
    for _ in 0..50 {
        written = runtime
            .logs(definition.id(), LogTail::new(10).unwrap())
            .await
            .unwrap();
        if written.last().map(LogLine::text) == Some("after") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let texts: Vec<&str> = written.iter().map(LogLine::text).collect();
    assert_eq!(texts, ["a".repeat(40_000).as_str(), "after"]);
    assert!(written[0].time().is_some());
}

/// The next line followed, which must come within a few seconds.
async fn next_line(lines: &mut FollowedLines) -> FollowedLine {
    tokio::time::timeout(Duration::from_secs(5), lines.next())
        .await
        .expect("no line came")
        .expect("the log ended")
        .unwrap()
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn follows_a_runners_log_as_it_is_written_and_picks_up_where_it_got_to() {
    let runtime = runtime();
    let definition = definition("following");
    let id = definition.id();
    let _removed = Removed(id);
    let mut spec = sleeping();
    // A line a second, each saying which run of the container wrote it.
    spec.command = [
        "sh",
        "-c",
        "run=$(($(cat /tmp/runs 2>/dev/null || echo 0) + 1)); echo $run > /tmp/runs; \
         line=0; while :; do line=$((line + 1)); echo \"run $run line $line\"; sleep 1; done",
    ]
    .map(str::to_owned)
    .to_vec();
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();
    runtime.launch(&definition, &spec).await.unwrap();
    let service = RunnerService::new(Arc::new(runtime.clone()), RunnerImages::default());
    let waiting = Instant::now();
    while runtime
        .logs(id, LogTail::new(2).unwrap())
        .await
        .unwrap()
        .len()
        < 2
    {
        assert!(
            waiting.elapsed() < Duration::from_secs(10),
            "it logged nothing"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Its latest lines first, then each as it is written.
    let mut following = service
        .follow_logs(id, LogTail::new(2).unwrap(), None)
        .await
        .unwrap();
    let earlier = [
        next_line(&mut following).await,
        next_line(&mut following).await,
    ];
    let written = next_line(&mut following).await;
    let number = |line: &FollowedLine| -> u32 {
        let text = line.line.text();
        assert!(text.starts_with("run 1 line "), "{text}");
        text["run 1 line ".len()..].parse().unwrap()
    };
    assert_eq!(number(&earlier[1]), number(&earlier[0]) + 1);
    assert_eq!(number(&written), number(&earlier[1]) + 1);
    assert!(earlier[0].cursor.unwrap().time() < written.cursor.unwrap().time());

    // Its end, once it stops.
    runtime.stop(id).await.unwrap();
    let mut last = written;
    let rest = tokio::time::timeout(Duration::from_secs(10), following.collect::<Vec<_>>())
        .await
        .expect("the log went on once the runner stopped");
    for line in rest {
        last = line.unwrap();
    }
    let whole: Vec<LogLine> = runtime
        .stream_logs(id, LogRead::default())
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(whole.last(), Some(&last.line));
    assert!(whole.iter().all(|line| line.time().is_some()));

    // Started again, followed from where it got to: the new run's lines,
    // and none of the lines it had.
    runtime.start(id).await.unwrap();
    let mut resumed = service
        .follow_logs(id, LogTail::new(100).unwrap(), last.cursor)
        .await
        .unwrap();
    assert_eq!(next_line(&mut resumed).await.line.text(), "run 2 line 1");
    assert_eq!(next_line(&mut resumed).await.line.text(), "run 2 line 2");

    assert!(matches!(
        runtime
            .stream_logs(RunnerId::generate(), LogRead::default())
            .await,
        Err(RuntimeError::NotFound(_))
    ));
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn stops_and_starts_a_runner_once_or_twice_alike() {
    let runtime = runtime();
    let (definition, _removed) = launched(&runtime, "stopped").await;
    let id = definition.id();

    runtime.stop(id).await.unwrap();
    runtime.stop(id).await.unwrap();
    let stopped = runtime.find(id).await.unwrap().unwrap();
    assert_eq!(stopped.status(), RunnerStatus::Exited);
    assert!(stopped.exit_code().is_some());

    runtime.start(id).await.unwrap();
    runtime.start(id).await.unwrap();
    assert_eq!(status(&runtime, id).await, RunnerStatus::Running);
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn stops_a_runner_being_restarted_and_keeps_the_code_it_exited_with() {
    let runtime = runtime();
    let definition = definition("unregistered");
    let id = definition.id();
    let _removed = Removed(id);
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();
    // What a runner that cannot register does: exits at once, with the
    // code that says so, to be started again by its restart policy.
    let mut spec = sleeping();
    spec.command = vec![
        "sh".to_owned(),
        "-c".to_owned(),
        format!("exit {}", Runner::UNREGISTERED_EXIT_CODE),
    ];
    runtime.launch(&definition, &spec).await.unwrap();
    let waiting = Instant::now();
    let restarting = loop {
        let runner = runtime.find(id).await.unwrap().unwrap();
        if runner.status() == RunnerStatus::Restarting {
            break runner;
        }
        assert!(
            waiting.elapsed() < Duration::from_secs(30),
            "the engine never restarted it"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(restarting.could_not_register());

    runtime.stop(id).await.unwrap();

    let stopped = runtime.find(id).await.unwrap().unwrap();
    assert_eq!(stopped.status(), RunnerStatus::Exited);
    assert!(stopped.could_not_register());
    // Stopped for good: its restart policy does not start it again.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(status(&runtime, id).await, RunnerStatus::Exited);
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn removes_a_runner_and_then_knows_it_no_more() {
    let runtime = runtime();
    let (definition, _removed) = launched(&runtime, "removed").await;
    let id = definition.id();

    runtime.remove(id).await.unwrap();

    assert_eq!(runtime.find(id).await.unwrap(), None);
    assert!(
        !runtime
            .list()
            .await
            .unwrap()
            .iter()
            .any(|runner| runner.id() == id)
    );
    assert!(matches!(
        runtime.remove(id).await,
        Err(RuntimeError::NotFound(_))
    ));
    assert!(matches!(
        runtime.start(id).await,
        Err(RuntimeError::NotFound(_))
    ));
    assert!(matches!(
        runtime.stop(id).await,
        Err(RuntimeError::NotFound(_))
    ));
}

#[tokio::test]
async fn says_when_the_engine_cannot_be_reached() {
    // A socket nothing listens on any more, as an engine that is down
    // leaves behind.
    let directory = tempfile::tempdir().unwrap();
    let socket = directory.path().join("docker.sock");
    drop(UnixListener::bind(&socket).unwrap());
    let docker =
        Docker::connect_with_socket(socket.to_str().unwrap(), 5, bollard::API_DEFAULT_VERSION)
            .unwrap();
    let runtime = DockerRuntime::new(docker);

    let error = runtime.list().await.unwrap_err();

    assert!(matches!(error, RuntimeError::Unreachable(_)), "{error:?}");
}
