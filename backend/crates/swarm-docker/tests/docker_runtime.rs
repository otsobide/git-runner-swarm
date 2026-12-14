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
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bollard::Docker;
use bollard::models::RestartPolicyNameEnum;
use bollard::query_parameters::InspectContainerOptions;
use futures_util::{StreamExt, TryStreamExt};
use swarm_application::ports::{
    EnvironmentVariable, LaunchSpec, LogRead, OwnEngine, PullProgress, RestartPolicy,
    RunnerRuntime, RuntimeError,
};
use swarm_application::{FollowedLine, FollowedLines, RunnerImages, RunnerService};
use swarm_docker::{DockerRuntime, EngineSocket, GpuDevices};
use swarm_domain::{
    CpuLimit, EngineAccess, Forge, GpuAccess, ImageReference, LogLine, LogStream, LogTail, LogTime,
    MemoryLimit, Replacement, Runner, RunnerDefinition, RunnerId, RunnerLabels, RunnerLifecycle,
    RunnerLimits, RunnerName, RunnerScope, RunnerStatus,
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
        own_engine: None,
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

/// The image the engines of runners' own run, unless the runtime is told.
const ENGINE_IMAGE: &str = "docker:29-dind";

/// What a runner of the tests' image shares with an engine of its own: a
/// work directory the image lacks, for a user of its own; a copy of a
/// directory the image has, which is nobody's there; and the socket
/// where a Docker CLI would look.
fn shares() -> OwnEngine {
    OwnEngine {
        shared: vec!["/work".to_owned()],
        copied: vec!["/home".to_owned()],
        socket: "/var/run/docker.sock".to_owned(),
        group: 4242,
        user: 1234,
    }
}

/// A runner to be given an engine of its own, and how to start it.
fn with_own_engine(name: &str) -> (RunnerDefinition, LaunchSpec) {
    let mut spec = sleeping();
    spec.own_engine = Some(shares());
    (definition(name).with_engine_access(EngineAccess::Own), spec)
}

/// The name of the container of the engine of a runner's own.
fn engine_of(id: RunnerId) -> String {
    format!("git-runner-swarm-{id}-docker")
}

/// Runs the Docker CLI, and answers what it wrote, trimmed.
fn docker(arguments: &[&str]) -> String {
    let ran = Command::new("docker").args(arguments).output().unwrap();
    assert!(
        ran.status.success(),
        "docker {arguments:?}: {}",
        String::from_utf8_lossy(&ran.stderr)
    );
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

/// Runs a command in a container, and answers what it wrote, trimmed.
fn inside(container: &str, command: &[&str]) -> String {
    docker(&[&["exec", container], command].concat())
}

/// The volumes labelled as parts of the engine of a runner's own, in
/// alphabetical order.
fn engine_volumes(id: RunnerId) -> Vec<String> {
    let label = format!("label=git-runner-swarm.engine-of={id}");
    let mut volumes: Vec<String> = docker(&["volume", "ls", "--quiet", "--filter", &label])
        .lines()
        .map(str::to_owned)
        .collect();
    volumes.sort_unstable();
    volumes
}

/// Removes a test's runner and the engine of its own when the test ends,
/// passed or not: the containers, and the volumes they shared.
struct RemovedWithEngine(RunnerId);

impl Drop for RemovedWithEngine {
    fn drop(&mut self) {
        let runner = format!("git-runner-swarm-{}", self.0);
        let _ = Command::new("docker")
            .args(["rm", "--force", "--volumes"])
            .args([
                &runner,
                &format!("{runner}-docker"),
                &format!("{runner}-docker-setup"),
            ])
            .output();
        let label = format!("label=git-runner-swarm.engine-of={}", self.0);
        let listed = Command::new("docker")
            .args(["volume", "ls", "--quiet", "--filter", &label])
            .output();
        for volume in listed
            .map(|listed| String::from_utf8_lossy(&listed.stdout).into_owned())
            .unwrap_or_default()
            .lines()
        {
            let _ = Command::new("docker")
                .args(["volume", "rm", volume])
                .output();
        }
    }
}

/// Whether anything is left of a runner in the engine: a container named
/// after it, or a volume of the engine of its own.
fn anything_left_of(id: RunnerId) -> bool {
    containers()
        .iter()
        .any(|name| name.contains(&id.to_string()))
        || !engine_volumes(id).is_empty()
}

/// What the engine says of a container.
async fn inspected(name: &str) -> bollard::models::ContainerInspectResponse {
    Docker::connect_with_defaults()
        .unwrap()
        .inspect_container(name, None::<InspectContainerOptions>)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn gives_a_runner_that_asks_for_it_an_engine_of_its_own() {
    let runtime = runtime();
    let (definition, spec) = with_own_engine("own-engine");
    let limits = RunnerLimits::new(
        Some(CpuLimit::parse("2").unwrap()),
        Some(MemoryLimit::parse("1g").unwrap()),
    );
    let definition = definition.with_limits(limits);
    let id = definition.id();
    let _removed = RemovedWithEngine(id);
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();

    let launched = runtime.launch(&definition, &spec).await.unwrap();

    assert_eq!(launched.status(), RunnerStatus::Running);
    assert_eq!(launched.definition(), &definition);
    let runner = inspected(&format!("git-runner-swarm-{id}")).await;
    let own = inspected(&engine_of(id)).await;

    // Its engine: a privileged container of the engine's image, running,
    // restarted and limited as the runner is.
    let config = own.config.unwrap();
    let host = own.host_config.unwrap();
    assert_eq!(config.image.as_deref(), Some(ENGINE_IMAGE));
    assert_eq!(
        config.cmd.unwrap(),
        [
            "dockerd",
            "--host=unix:///var/run/docker.sock",
            "--group=4242"
        ]
    );
    assert_eq!(host.privileged, Some(true));
    assert_eq!(
        host.restart_policy.unwrap().name,
        Some(RestartPolicyNameEnum::UNLESS_STOPPED)
    );
    assert_eq!(host.nano_cpus, Some(2_000_000_000));
    assert_eq!(host.memory, Some(1024 * 1024 * 1024));
    assert_eq!(own.state.unwrap().running, Some(true));

    // The runner's, and no runner itself: it is never listed as one.
    let labels = config.labels.unwrap();
    assert_eq!(
        labels.get("git-runner-swarm.engine-of"),
        Some(&id.to_string())
    );
    assert!(!labels.contains_key("git-runner-swarm.managed"));
    let listed = runtime.list().await.unwrap();
    assert_eq!(listed.iter().filter(|runner| runner.id() == id).count(), 1);
    let runners = docker(&[
        "ps",
        "--all",
        "--filter",
        "label=git-runner-swarm.managed=true",
        "--format",
        "{{.Names}}",
    ]);
    assert!(!runners.lines().any(|name| name == engine_of(id)));

    // The runner is in its engine's network, and of the socket's group,
    // with no privilege of its own.
    let runner_host = runner.host_config.unwrap();
    assert_eq!(
        runner_host.network_mode,
        Some(format!("container:{}", own.id.unwrap()))
    );
    assert_eq!(runner_host.group_add, Some(vec!["4242".to_owned()]));
    assert_eq!(runner_host.privileged, Some(false));
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn shares_a_runners_files_and_its_engines_socket_at_the_same_paths() {
    let runtime = runtime();
    let (definition, spec) = with_own_engine("sharing");
    let id = definition.id();
    let _removed = RemovedWithEngine(id);
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();

    runtime.launch(&definition, &spec).await.unwrap();

    // The volumes: the socket's directory and the work directory in both
    // containers, at the same paths; the copy in the engine alone.
    let volumes_of = |mounts: Option<Vec<bollard::models::MountPoint>>| {
        let mut volumes: Vec<(String, String)> = mounts
            .unwrap_or_default()
            .into_iter()
            .filter(|mount| mount.destination.as_deref() != Some("/var/lib/docker"))
            .map(|mount| (mount.destination.unwrap(), mount.name.unwrap()))
            .collect();
        volumes.sort_unstable();
        volumes
    };
    let volume = |directory: &str| format!("git-runner-swarm-{id}-{directory}");
    let runner = format!("git-runner-swarm-{id}");
    assert_eq!(
        volumes_of(inspected(&runner).await.mounts),
        [
            ("/var/run".to_owned(), volume("var-run")),
            ("/work".to_owned(), volume("work")),
        ]
    );
    assert_eq!(
        volumes_of(inspected(&engine_of(id)).await.mounts),
        [
            ("/home".to_owned(), volume("home")),
            ("/var/run".to_owned(), volume("var-run")),
            ("/work".to_owned(), volume("work")),
        ]
    );
    assert_eq!(
        engine_volumes(id),
        [volume("home"), volume("var-run"), volume("work")]
    );

    // What prepared the volumes is gone, having given the work directory
    // to the runner's user. What the runner writes there, its engine reads.
    assert!(!containers().contains(&format!("{runner}-docker-setup")));
    assert_eq!(inside(&runner, &["stat", "-c", "%u", "/work"]), "1234");
    inside(&runner, &["sh", "-c", "echo from the runner > /work/file"]);
    assert_eq!(
        inside(&engine_of(id), &["cat", "/work/file"]),
        "from the runner"
    );

    // The engine's copy is as the runner's image has the directory, which
    // is nobody's there, and root's in the engine's own image.
    assert_eq!(inside(&runner, &["stat", "-c", "%U", "/home"]), "nobody");
    assert_eq!(
        inside(&engine_of(id), &["stat", "-c", "%u", "/home"]),
        inside(&runner, &["stat", "-c", "%u", "/home"])
    );

    // The engine listens where the runner looks, for the runner's group.
    let waiting = Instant::now();
    while Command::new("docker")
        .args(["exec", &runner, "test", "-S", "/var/run/docker.sock"])
        .status()
        .is_ok_and(|found| !found.success())
    {
        assert!(
            waiting.elapsed() < Duration::from_secs(120),
            "the engine never listened: {}",
            docker(&["logs", "--tail", "20", &engine_of(id)])
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(
        inside(&runner, &["stat", "-c", "%g", "/var/run/docker.sock"]),
        "4242"
    );
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn stops_starts_and_removes_a_runner_together_with_its_engine() {
    let runtime = runtime();
    let (definition, spec) = with_own_engine("lives-and-dies-together");
    let id = definition.id();
    let _removed = RemovedWithEngine(id);
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();
    runtime.launch(&definition, &spec).await.unwrap();
    let runner = format!("git-runner-swarm-{id}");
    let state = |container: &str| docker(&["inspect", "--format", "{{.State.Status}}", container]);
    // The volume the engine keeps its own images and containers in.
    let engines_own = docker(&[
        "inspect",
        "--format",
        r#"{{range .Mounts}}{{if eq .Destination "/var/lib/docker"}}{{.Name}}{{end}}{{end}}"#,
        &engine_of(id),
    ]);
    assert!(!engines_own.is_empty());

    runtime.stop(id).await.unwrap();
    runtime.stop(id).await.unwrap();

    assert_eq!(state(&runner), "exited");
    assert_eq!(state(&engine_of(id)), "exited");

    runtime.start(id).await.unwrap();
    runtime.start(id).await.unwrap();

    assert_eq!(state(&engine_of(id)), "running");
    assert_eq!(status(&runtime, id).await, RunnerStatus::Running);
    // In the network of its engine as it now runs, not as it last ran.
    assert!(
        inside(&runner, &["ls", "/sys/class/net"])
            .lines()
            .any(|interface| interface == "eth0")
    );

    runtime.remove(id).await.unwrap();

    assert_eq!(runtime.find(id).await.unwrap(), None);
    assert!(!anything_left_of(id), "something of the runner is left");
    assert!(
        !docker(&["volume", "ls", "--quiet"])
            .lines()
            .any(|volume| volume == engines_own),
        "the engine's own volume is left"
    );
    assert!(matches!(
        runtime.remove(id).await,
        Err(RuntimeError::NotFound(_))
    ));
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn stops_the_engine_of_a_runner_stopped_while_it_is_being_restarted() {
    let runtime = runtime();
    let (definition, mut spec) = with_own_engine("unregistered-with-an-engine");
    let id = definition.id();
    let _removed = RemovedWithEngine(id);
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();
    // What a runner that cannot register does, which the panel stops
    // rather than have restarted for ever: its engine is not to be left
    // running without it.
    spec.command = vec![
        "sh".to_owned(),
        "-c".to_owned(),
        format!("exit {}", Runner::UNREGISTERED_EXIT_CODE),
    ];
    runtime.launch(&definition, &spec).await.unwrap();
    let waiting = Instant::now();
    while status(&runtime, id).await != RunnerStatus::Restarting {
        assert!(
            waiting.elapsed() < Duration::from_secs(30),
            "the engine never restarted it"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    runtime.stop(id).await.unwrap();

    let stopped = runtime.find(id).await.unwrap().unwrap();
    assert_eq!(stopped.status(), RunnerStatus::Exited);
    assert!(stopped.could_not_register());
    assert_eq!(
        docker(&["inspect", "--format", "{{.State.Status}}", &engine_of(id)]),
        "exited"
    );
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn removes_what_a_removal_that_failed_half_way_left_of_an_engine() {
    let runtime = runtime();
    let (definition, spec) = with_own_engine("half-removed");
    let id = definition.id();
    let _removed = RemovedWithEngine(id);
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();
    runtime.launch(&definition, &spec).await.unwrap();
    // The runner's container gone, and its engine and their volumes not.
    docker(&["rm", "--force", &format!("git-runner-swarm-{id}")]);

    runtime.remove(id).await.unwrap();

    assert!(!anything_left_of(id), "something of the runner is left");
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn restarts_a_runner_whose_engine_was_restarted_without_it() {
    let runtime = runtime();
    let (definition, spec) = with_own_engine("left-behind");
    let id = definition.id();
    let _removed = RemovedWithEngine(id);
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();
    runtime.launch(&definition, &spec).await.unwrap();
    let runner = format!("git-runner-swarm-{id}");
    // Whether the runner has a way out of its container: asked of the
    // runner itself, which cannot answer while it is being restarted.
    let in_a_network = || {
        Command::new("docker")
            .args(["exec", &runner, "ls", "/sys/class/net"])
            .output()
            .is_ok_and(|listed| String::from_utf8_lossy(&listed.stdout).contains("eth0"))
    };
    let started = || docker(&["inspect", "--format", "{{.State.StartedAt}}", &runner]);
    let first_started = started();

    // A runner in its engine's network is left as it is.
    runtime.list().await.unwrap();
    assert!(in_a_network());
    assert_eq!(started(), first_started);

    // As its restart policy restarts an engine that failed: the runner
    // runs on, in a network that is no more, until runners are listed.
    // Any list restarts it, another test's as well as this one's.
    docker(&["restart", "--time", "1", &engine_of(id)]);
    runtime.list().await.unwrap();

    let waiting = Instant::now();
    while !in_a_network() {
        assert!(
            waiting.elapsed() < Duration::from_secs(60),
            "the runner was left in a network that is no more"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_ne!(started(), first_started);
    assert_eq!(status(&runtime, id).await, RunnerStatus::Running);
}

/// That giving a runner an engine of its own is what failed.
fn assert_no_engine_of_its_own(error: RuntimeError) {
    let RuntimeError::Failed(message) = error else {
        panic!("not a failure to launch: {error:?}");
    };
    assert!(
        message.starts_with("could not give the runner a Docker of its own: "),
        "{message}"
    );
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn leaves_nothing_of_a_runner_given_an_engine_whose_launch_fails() {
    let (definition, spec) = with_own_engine("never-launched");
    let id = definition.id();
    let _removed = RemovedWithEngine(id);
    runtime()
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();

    // A runner's image the engine does not have fails first of all, once
    // the volumes are made: there is nothing to prepare them from.
    let mut imageless = spec.clone();
    imageless.image = ImageReference::new("git-runner-swarm-no-such-runner:never").unwrap();
    let unprepared = runtime().launch(&definition, &imageless).await.unwrap_err();

    assert_no_engine_of_its_own(unprepared);
    assert!(!anything_left_of(id), "something of the runner is left");

    // An engine's image that holds no engine fails last of all, once the
    // volumes are prepared and both containers made: it cannot start.
    let engineless = runtime()
        .with_engine_image(ImageReference::new(IMAGE).unwrap())
        .launch(&definition, &spec)
        .await
        .unwrap_err();

    assert_no_engine_of_its_own(engineless);
    assert_eq!(runtime().find(id).await.unwrap(), None);
    assert!(!anything_left_of(id), "something of the runner is left");
}

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn makes_nothing_for_a_runner_it_cannot_give_an_engine_of_its_own() {
    let (definition, spec) = with_own_engine("no-engine");
    let id = definition.id();
    let _removed = RemovedWithEngine(id);
    runtime()
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();

    // The engine's image cannot be pulled.
    let missing =
        ImageReference::new("ghcr.io/otsobide/git-runner-swarm-no-such-engine:never").unwrap();
    let unpulled = runtime()
        .with_engine_image(missing.clone())
        .launch(&definition, &spec)
        .await
        .unwrap_err();
    // The runner's image does not say what its runners would share with
    // an engine.
    let silent = runtime()
        .launch(&definition, &sleeping())
        .await
        .unwrap_err();

    assert!(
        matches!(&unpulled, RuntimeError::ImageUnavailable { image, .. } if *image == missing),
        "{unpulled:?}"
    );
    assert_no_engine_of_its_own(silent);
    assert_eq!(runtime().find(id).await.unwrap(), None);
    assert!(!anything_left_of(id), "something of the runner is left");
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

#[tokio::test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
async fn keeps_with_its_container_that_a_runner_is_replaced_after_each_job() {
    let runtime = runtime();
    let definition = RunnerDefinition::new(
        RunnerId::generate(),
        Forge::GitHub,
        RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
        RunnerName::new("replaced-after-each-job").unwrap(),
        RunnerLabels::default(),
        RunnerLifecycle::Ephemeral,
    )
    .with_replacement(Replacement::AfterEachJob);
    let _removed = Removed(definition.id());
    runtime
        .ensure_image(&ImageReference::new(IMAGE).unwrap())
        .await
        .unwrap();

    let launched = runtime.launch(&definition, &sleeping()).await.unwrap();
    let found = runtime.find(definition.id()).await.unwrap().unwrap();
    let label = Command::new("docker")
        .args([
            "inspect",
            "--format",
            r#"{{index .Config.Labels "git-runner-swarm.replace"}}"#,
            &format!("git-runner-swarm-{}", definition.id()),
        ])
        .output()
        .unwrap();

    assert_eq!(
        launched.definition().replacement(),
        Replacement::AfterEachJob
    );
    assert_eq!(found.definition(), &definition);
    assert_eq!(
        String::from_utf8_lossy(&label.stdout).trim(),
        "after-each-job"
    );
}

/// An image the tests can afford to remove and pull again. Not [`IMAGE`]:
/// whatever else tests on the same engine runs containers of that one.
const PULLED_IMAGE: &str = "busybox:1.36";

/// Removes an image from the engine with the Docker CLI, if it is there.
fn remove_image(image: &str) {
    let _ = Command::new("docker").args(["rmi", image]).output();
}

/// Removes a test's image when the test ends, passed or not.
struct RemovedImage(&'static str);

impl Drop for RemovedImage {
    fn drop(&mut self) {
        remove_image(self.0);
    }
}

#[tokio::test]
#[ignore = "needs a Docker engine and its registry; run with --include-ignored"]
async fn pulls_an_image_it_lacks_saying_how_far_along_and_again_once_it_has_it() {
    let runtime = runtime();
    let image = ImageReference::new(PULLED_IMAGE).unwrap();
    let _removed = RemovedImage(PULLED_IMAGE);
    remove_image(PULLED_IMAGE);
    let told = Mutex::new(Vec::new());

    let before = runtime.has_image(&image).await.unwrap();
    runtime
        .pull_image(&image, &|progress| told.lock().unwrap().push(progress))
        .await
        .unwrap();
    let after = runtime.has_image(&image).await.unwrap();
    // Pulled again, as an image is to bring it up to date.
    runtime.pull_image(&image, &|_| {}).await.unwrap();

    assert!(!before);
    assert!(after);
    assert!(runtime.has_image(&image).await.unwrap());
    let told = told.into_inner().unwrap();
    assert!(
        told.windows(2).all(|pair| pair[0] < pair[1]),
        "the pull went backwards, or said the same twice: {told:?}"
    );
    assert_eq!(told.last(), Some(&PullProgress::percent(100)), "{told:?}");
}

#[tokio::test]
#[ignore = "needs a Docker engine and its registry; run with --include-ignored"]
async fn says_why_its_registry_refused_an_image_that_does_not_exist() {
    let runtime = runtime();
    let missing =
        ImageReference::new("ghcr.io/otsobide/git-runner-swarm-no-such-image:never").unwrap();

    let error = runtime.pull_image(&missing, &|_| {}).await.unwrap_err();

    let RuntimeError::ImageUnavailable { image, reason } = error else {
        panic!("not an image that could not be pulled: {error:?}");
    };
    assert_eq!(image, missing);
    assert!(reason.contains("denied"), "{reason}");
    assert!(!runtime.has_image(&missing).await.unwrap());
}
