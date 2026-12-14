//! A Docker of a runner's own, with the image GitHub's runners really run
//! in: the official image's adapter and the Docker runtime put together,
//! as only the server puts them, against a real engine.
//!
//! No runner is registered: nothing here has a token GitHub would take.
//! The container is launched as the panel launches one, but for its
//! command, which sleeps, and what a job would do is done by hand, with
//! the Docker CLI the image comes with: mount the job's files into a
//! container, publish a port, hand a container the runner's Node.
//!
//! Ignored unless asked for (`cargo test -p swarm-server -- --include-ignored`):
//! it needs a Docker engine that runs privileged containers, GitHub's
//! image, which is over 2 GB and pulled if the engine lacks it, and the
//! network, for the runner's own engine to pull a small image.

use std::process::Command;
use std::time::{Duration, Instant};

use swarm_application::ports::{RunnerImage, RunnerRuntime};
use swarm_docker::DockerRuntime;
use swarm_domain::{
    EngineAccess, Forge, RegistrationToken, RunnerDefinition, RunnerId, RunnerLabels,
    RunnerLifecycle, RunnerName, RunnerScope,
};
use swarm_github::GitHubOfficialImage;

/// A small image for the containers the jobs would start.
const JOB_IMAGE: &str = "busybox:1.37";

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

/// Runs a command in a container, as the container's own user, and
/// answers what it wrote, trimmed.
fn inside(container: &str, command: &[&str]) -> String {
    docker(&[&["exec", container], command].concat())
}

/// Whether a command run in a container succeeds.
fn succeeds_inside(container: &str, command: &[&str]) -> bool {
    Command::new("docker")
        .args(["exec", container])
        .args(command)
        .output()
        .is_ok_and(|ran| ran.status.success())
}

/// Waits for a command run in a container to succeed, as long as an
/// engine may take to start, or to pull a small image.
async fn eventually(container: &str, command: &[&str]) {
    let waiting = Instant::now();
    while !succeeds_inside(container, command) {
        assert!(
            waiting.elapsed() < Duration::from_secs(180),
            "{command:?} never succeeded in {container}"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// The volumes labelled as parts of the engine of a runner's own.
fn engine_volumes(id: RunnerId) -> Vec<String> {
    let label = format!("label=git-runner-swarm.engine-of={id}");
    docker(&["volume", "ls", "--quiet", "--filter", &label])
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Removes the test's runner and the engine of its own when the test
/// ends, passed or not: the containers, and the volumes they shared.
struct Removed(RunnerId);

impl Drop for Removed {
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

/// Where the runner of GitHub's image works, and keeps its Node.
const WORK: &str = "/home/runner/_work";
const EXTERNALS: &str = "/home/runner/externals";

/// What the runner writes in its work directory, a container its job
/// starts finds at the same path; and what that container writes, the
/// runner finds.
async fn shares_its_work_with_the_containers_of_its_jobs(runner: &str) {
    let mounted = format!("{WORK}/repository:/src");
    let write =
        format!("mkdir -p {WORK}/repository && echo from the runner > {WORK}/repository/file");
    inside(runner, &["sh", "-c", &write]);
    eventually(runner, &["docker", "pull", "--quiet", JOB_IMAGE]).await;

    let read = ["docker", "run", "--rm", "--volume", &mounted, JOB_IMAGE];
    assert_eq!(
        inside(runner, &[&read[..], &["cat", "/src/file"]].concat()),
        "from the runner"
    );
    inside(
        runner,
        &[&read[..], &["sh", "-c", "echo from the job > /src/made"]].concat(),
    );
    assert_eq!(
        inside(runner, &["cat", &format!("{WORK}/repository/made")]),
        "from the job"
    );
}

/// A port a container of its job publishes is on the runner's own
/// `localhost`, as a job's `services:` are reached.
async fn reaches_what_its_jobs_publish_on_localhost(runner: &str) {
    let serve =
        "mkdir /www && echo from the service > /www/index.html && exec httpd -f -p 80 -h /www";
    inside(
        runner,
        &[
            "docker",
            "run",
            "--detach",
            "--publish",
            "8080:80",
            JOB_IMAGE,
            "sh",
            "-c",
            serve,
        ],
    );

    let ask = ["curl", "--silent", "--fail", "http://localhost:8080/"];
    eventually(runner, &ask).await;
    assert_eq!(inside(runner, &ask), "from the service");
}

/// Its engine holds the Node the runner hands the containers of a
/// `container:` job, at the path the runner has it at, and its socket,
/// which the runner hands them too. The runner's own Node is still its
/// own: it can move it aside, as it does to update itself.
fn hands_its_jobs_containers_its_node_and_its_engine(runner: &str, engine: &str) {
    let nodes = inside(runner, &["ls", EXTERNALS]);
    assert!(nodes.lines().any(|node| node == "node24"), "{nodes}");
    assert_eq!(inside(engine, &["ls", EXTERNALS]), nodes);

    let node = format!("{EXTERNALS}:/__e:ro");
    let socket = "/var/run/docker.sock:/var/run/docker.sock";
    for (mounted, there) in [
        (node.as_str(), ["test", "-x", "/__e/node24/bin/node"]),
        (socket, ["test", "-S", "/var/run/docker.sock"]),
    ] {
        let run = ["docker", "run", "--rm", "--volume", mounted, JOB_IMAGE];
        inside(runner, &[&run[..], &there[..]].concat());
    }

    let aside = "mv externals externals.moved && mv externals.moved externals";
    inside(runner, &["sh", "-c", aside]);
}

#[tokio::test]
#[ignore = "needs a Docker engine, GitHub's runner image and the network; run with --include-ignored"]
async fn gives_the_jobs_of_a_github_runner_a_docker_of_their_own_that_holds_their_files() {
    let runtime = DockerRuntime::connect().unwrap().with_stop_timeout(5);
    let definition = RunnerDefinition::new(
        RunnerId::generate(),
        Forge::GitHub,
        RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
        RunnerName::new("own-docker").unwrap(),
        RunnerLabels::parse_comma_separated("integration-test").unwrap(),
        RunnerLifecycle::Ephemeral,
    )
    .with_engine_access(EngineAccess::Own);
    let id = definition.id();
    let _removed = Removed(id);
    let mut spec = GitHubOfficialImage::default()
        .launch_spec(&definition, &RegistrationToken::new("NEVER-USED").unwrap());
    spec.command = vec!["sleep".to_owned(), "900".to_owned()];
    runtime.ensure_image(&spec.image).await.unwrap();

    runtime.launch(&definition, &spec).await.unwrap();

    let runner = format!("git-runner-swarm-{id}");
    let engine = format!("{runner}-docker");
    // The runner, as the image's own user, reaches its engine once the
    // engine listens, and is told to wait until it does.
    eventually(&runner, &["docker", "info"]).await;
    assert_eq!(inside(&runner, &["id", "--user", "--name"]), "runner");
    assert_eq!(
        inside(&runner, &["printenv", "RUNNER_WAIT_FOR_DOCKER_IN_SECONDS"]),
        "120"
    );
    // An engine of its own: none of the host's containers is in it.
    assert_eq!(inside(&runner, &["docker", "ps", "--all", "--quiet"]), "");
    // And it reaches GitHub from its engine's network, by name.
    let github = [
        "curl",
        "--silent",
        "--fail",
        "--head",
        "https://github.com/",
    ];
    eventually(&runner, &github).await;

    shares_its_work_with_the_containers_of_its_jobs(&runner).await;
    reaches_what_its_jobs_publish_on_localhost(&runner).await;
    hands_its_jobs_containers_its_node_and_its_engine(&runner, &engine);

    runtime.remove(id).await.unwrap();

    assert_eq!(runtime.find(id).await.unwrap(), None);
    assert!(engine_volumes(id).is_empty(), "its volumes are left");
    let left = docker(&["ps", "--all", "--format", "{{.Names}}"]);
    assert!(!left.contains(&id.to_string()), "a container is left");
}
