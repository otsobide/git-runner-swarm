//! A Docker engine of a runner's own, for its jobs: a second container
//! beside the runner's, running an engine (Docker in Docker), and the
//! volumes the two share.
//!
//! The containers a job starts are that engine's, started beside the
//! runner and not inside it, and the runner tells the engine its own
//! paths. So the engine is given what the runner's image says it must
//! hold, at the same paths, as volumes of the runner's:
//!
//! - the directory of the engine's socket, where the engine listens and
//!   the runner's Docker CLI looks;
//! - the directories both use, the same files in both;
//! - a copy of the directories of the image's that the engine only reads.
//!
//! A third container, of the runner's own image, prepares the volumes
//! before either starts: Docker fills an empty volume with what the image
//! has at the path it is mounted at, when a container is created with it,
//! and the container then gives the shared directories to the runner's
//! user. It is removed once it has.
//!
//! The runner's container joins the engine's network, so a port one of
//! its jobs' containers publishes is on the runner's own `localhost`.
//!
//! An engine needs privileges of the host's to run: its container is
//! privileged, and is no boundary between a job and the host.

use std::path::Path;

use bollard::models::{
    ContainerCreateBody, HostConfig, Mount, MountType, MountVolumeOptions,
    RestartPolicy as DockerRestartPolicy, RestartPolicyNameEnum, VolumeCreateRequest,
};
use swarm_application::ports::{OwnEngine, RestartPolicy};
use swarm_domain::{ImageReference, RunnerId, RunnerLimits};

use crate::labels;
use crate::runtime::container_name as runner_container_name;

/// The image engines run unless told otherwise: Docker's own image of its
/// engine in a container, of the major version current when this was
/// written, so that a new major version is taken up on purpose.
pub(crate) const DEFAULT_IMAGE: &str = "docker:29-dind";

/// [`DEFAULT_IMAGE`], as a reference to it.
pub(crate) fn default_image() -> ImageReference {
    ImageReference::new(DEFAULT_IMAGE).expect("the default image is a valid reference")
}

/// The name of the container the engine of a runner's own runs in.
pub(crate) fn container_name(id: RunnerId) -> String {
    format!("{}-docker", runner_container_name(id))
}

/// The name of the container that prepares the volumes of a runner's own
/// engine.
pub(crate) fn setup_name(id: RunnerId) -> String {
    format!("{}-docker-setup", runner_container_name(id))
}

/// The name of the volume holding `directory` for a runner and its
/// engine: the runner's container's name, and the directory's path with
/// `-` for whatever a volume's name cannot hold.
pub(crate) fn volume_name(id: RunnerId, directory: &str) -> String {
    let path: String = directory
        .trim_matches('/')
        .chars()
        .map(|character| match character {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '.' => character,
            _ => '-',
        })
        .collect();
    format!("{}-{path}", runner_container_name(id))
}

/// The directory the engine's socket is in: the engine's to write to, and
/// the runner's to find the socket in.
fn socket_directory(shares: &OwnEngine) -> &str {
    Path::new(&shares.socket)
        .parent()
        .and_then(Path::to_str)
        .unwrap_or("/")
}

/// The volumes a runner and its engine share, to create before either
/// container: each labelled as a part of that runner's engine, to be
/// found again when the runner is removed.
pub(crate) fn volumes(id: RunnerId, shares: &OwnEngine) -> Vec<VolumeCreateRequest> {
    std::iter::once(socket_directory(shares))
        .chain(shares.shared.iter().map(String::as_str))
        .chain(shares.copied.iter().map(String::as_str))
        .map(|directory| VolumeCreateRequest {
            name: Some(volume_name(id, directory)),
            labels: Some(labels::engine_of(id)),
            ..VolumeCreateRequest::default()
        })
        .collect()
}

/// The volume of `directory`, mounted at it. `filled` from what the
/// container's image has there if the volume is still empty, as only the
/// container that prepares the volumes wants; taken as it is otherwise.
fn volume_at(id: RunnerId, directory: &str, filled: bool) -> Mount {
    Mount {
        typ: Some(MountType::VOLUME),
        source: Some(volume_name(id, directory)),
        target: Some(directory.to_owned()),
        volume_options: (!filled).then(|| MountVolumeOptions {
            no_copy: Some(true),
            ..MountVolumeOptions::default()
        }),
        ..Mount::default()
    }
}

/// What the container of a runner given an engine of its own mounts: the
/// directory of the engine's socket, and the directories it shares with
/// the engine. Not the engine's copies: those directories stay the
/// runner's own, to change as it likes.
pub(crate) fn runner_mounts(id: RunnerId, shares: &OwnEngine) -> Vec<Mount> {
    std::iter::once(socket_directory(shares))
        .chain(shares.shared.iter().map(String::as_str))
        .map(|directory| volume_at(id, directory, false))
        .collect()
}

/// The network a runner given an engine of its own is in: its engine's,
/// so that what a job's container publishes there is on the runner's
/// `localhost`.
pub(crate) fn runner_network(id: RunnerId) -> String {
    format!("container:{}", container_name(id))
}

/// The container that prepares the volumes of a runner's engine: one of
/// the runner's own `image`, so that Docker fills the volumes with what
/// that image has at their paths, whose only work is to give the shared
/// directories to the runner's user. It needs to be root for that, and
/// nothing of the network.
pub(crate) fn setup_body(
    id: RunnerId,
    image: &ImageReference,
    shares: &OwnEngine,
) -> ContainerCreateBody {
    let mut chown = vec![shares.user.to_string()];
    chown.extend(shares.shared.iter().cloned());
    ContainerCreateBody {
        image: Some(image.to_string()),
        user: Some("0".to_owned()),
        entrypoint: Some(vec!["chown".to_owned()]),
        cmd: Some(chown),
        labels: Some(labels::engine_of(id)),
        network_disabled: Some(true),
        host_config: Some(HostConfig {
            network_mode: Some("none".to_owned()),
            mounts: Some(
                shares
                    .shared
                    .iter()
                    .chain(&shares.copied)
                    .map(|directory| volume_at(id, directory, true))
                    .collect(),
            ),
            ..HostConfig::default()
        }),
        ..ContainerCreateBody::default()
    }
}

/// The container the engine of a runner's own runs in: a privileged one
/// of `image`, whose engine listens on the socket the runner looks for,
/// for the group the runner's user joins, and holds every volume of the
/// runner's at the runner's paths. It restarts as its runner does, and is
/// limited as its runner is: the limits hold the engine and every
/// container the jobs start in it, taken together.
///
/// It is labelled as a part of the runner's engine, and not as a runner:
/// it is never listed as one.
pub(crate) fn engine_body(
    id: RunnerId,
    image: &ImageReference,
    shares: &OwnEngine,
    restart: RestartPolicy,
    limits: RunnerLimits,
) -> ContainerCreateBody {
    ContainerCreateBody {
        image: Some(image.to_string()),
        cmd: Some(vec![
            "dockerd".to_owned(),
            format!("--host=unix://{}", shares.socket),
            format!("--group={}", shares.group),
        ]),
        labels: Some(labels::engine_of(id)),
        host_config: Some(HostConfig {
            privileged: Some(true),
            restart_policy: Some(DockerRestartPolicy {
                name: Some(match restart {
                    RestartPolicy::Never => RestartPolicyNameEnum::NO,
                    RestartPolicy::UnlessStopped => RestartPolicyNameEnum::UNLESS_STOPPED,
                }),
                maximum_retry_count: None,
            }),
            nano_cpus: limits
                .cpus()
                .map(|cpus| i64::from(cpus.millis()) * 1_000_000),
            memory: limits
                .memory()
                .map(|memory| i64::try_from(memory.bytes()).unwrap_or(i64::MAX)),
            mounts: Some(
                std::iter::once(socket_directory(shares))
                    .chain(shares.shared.iter().map(String::as_str))
                    .chain(shares.copied.iter().map(String::as_str))
                    .map(|directory| volume_at(id, directory, false))
                    .collect(),
            ),
            ..HostConfig::default()
        }),
        ..ContainerCreateBody::default()
    }
}

/// When a container was started, as the engine writes it: in UTC, to the
/// nanosecond, without the zeros a fraction ends with. Read as the second
/// it names and the nanoseconds past it, which order as time does where
/// the text itself would not.
fn instant(written: &str) -> Option<(&str, u32)> {
    let written = written.strip_suffix('Z')?;
    let (second, fraction) = written.split_once('.').unwrap_or((written, ""));
    if fraction.len() > 9 || !fraction.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    Some((second, format!("{fraction:0<9}").parse().ok()?))
}

/// Whether a runner started at `runner_started` was left behind by its
/// engine, started at `engine_started`: the engine was started after it,
/// so the network the runner joined is gone. Times the engine did not
/// write as expected say nothing.
pub(crate) fn left_behind(runner_started: &str, engine_started: &str) -> bool {
    match (instant(runner_started), instant(engine_started)) {
        (Some(runner), Some(engine)) => runner < engine,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use swarm_domain::{CpuLimit, MemoryLimit};

    use super::*;

    const ID: &str = "67e55044-10b1-426f-9247-bb680e5fe0c8";

    fn id() -> RunnerId {
        ID.parse().unwrap()
    }

    fn shares() -> OwnEngine {
        OwnEngine {
            shared: vec!["/home/runner/_work".to_owned()],
            copied: vec!["/home/runner/externals".to_owned()],
            socket: "/var/run/docker.sock".to_owned(),
            group: 123,
            user: 1001,
        }
    }

    fn image(reference: &str) -> ImageReference {
        ImageReference::new(reference).unwrap()
    }

    /// Where each mount is, the volume it is of, and whether the volume is
    /// taken as it is.
    fn mounted(mounts: &[Mount]) -> Vec<(String, String, bool)> {
        mounts
            .iter()
            .map(|mount| {
                assert_eq!(mount.typ, Some(MountType::VOLUME));
                (
                    mount.target.clone().unwrap(),
                    mount.source.clone().unwrap(),
                    mount
                        .volume_options
                        .as_ref()
                        .and_then(|options| options.no_copy)
                        .unwrap_or(false),
                )
            })
            .collect()
    }

    fn volume(directory: &str) -> String {
        format!("git-runner-swarm-{ID}-{directory}")
    }

    #[test]
    fn names_the_engines_container_and_its_volumes_after_the_runner() {
        assert_eq!(
            container_name(id()),
            format!("git-runner-swarm-{ID}-docker")
        );
        assert_eq!(
            setup_name(id()),
            format!("git-runner-swarm-{ID}-docker-setup")
        );
        assert_eq!(
            volume_name(id(), "/home/runner/_work"),
            format!("git-runner-swarm-{ID}-home-runner-_work")
        );
        assert_eq!(
            volume_name(id(), "/opt/my runner/work/"),
            format!("git-runner-swarm-{ID}-opt-my-runner-work")
        );
    }

    #[test]
    fn makes_a_labelled_volume_of_the_sockets_directory_and_of_each_directory() {
        let volumes = volumes(id(), &shares());

        let names: Vec<&str> = volumes
            .iter()
            .map(|volume| volume.name.as_deref().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                volume("var-run"),
                volume("home-runner-_work"),
                volume("home-runner-externals"),
            ]
        );
        for volume in &volumes {
            assert_eq!(volume.labels, Some(labels::engine_of(id())));
        }
    }

    #[test]
    fn mounts_the_socket_and_what_is_shared_into_the_runner_but_not_the_copies() {
        assert_eq!(
            mounted(&runner_mounts(id(), &shares())),
            [
                ("/var/run".to_owned(), volume("var-run"), true),
                (
                    "/home/runner/_work".to_owned(),
                    volume("home-runner-_work"),
                    true
                ),
            ]
        );
    }

    #[test]
    fn puts_the_runner_in_its_engines_network() {
        assert_eq!(
            runner_network(id()),
            format!("container:git-runner-swarm-{ID}-docker")
        );
    }

    #[test]
    fn prepares_the_volumes_from_the_runners_image_as_root_and_offline() {
        let body = setup_body(id(), &image("runner:latest"), &shares());
        let host = body.host_config.unwrap();

        assert_eq!(body.image.as_deref(), Some("runner:latest"));
        assert_eq!(body.user.as_deref(), Some("0"));
        assert_eq!(body.entrypoint.unwrap(), ["chown"]);
        assert_eq!(body.cmd.unwrap(), ["1001", "/home/runner/_work"]);
        assert_eq!(body.labels, Some(labels::engine_of(id())));
        assert_eq!(body.network_disabled, Some(true));
        assert_eq!(host.network_mode.as_deref(), Some("none"));
        // Filled from the image, as no other container's volumes are.
        assert_eq!(
            mounted(&host.mounts.unwrap()),
            [
                (
                    "/home/runner/_work".to_owned(),
                    volume("home-runner-_work"),
                    false
                ),
                (
                    "/home/runner/externals".to_owned(),
                    volume("home-runner-externals"),
                    false
                ),
            ]
        );
    }

    #[test]
    fn runs_the_engine_privileged_on_the_runners_socket_for_its_group() {
        let body = engine_body(
            id(),
            &image("docker:29-dind"),
            &shares(),
            RestartPolicy::UnlessStopped,
            RunnerLimits::none(),
        );
        let host = body.host_config.unwrap();

        assert_eq!(body.image.as_deref(), Some("docker:29-dind"));
        assert_eq!(
            body.cmd.unwrap(),
            [
                "dockerd",
                "--host=unix:///var/run/docker.sock",
                "--group=123"
            ]
        );
        assert_eq!(host.privileged, Some(true));
        assert_eq!(
            mounted(&host.mounts.unwrap()),
            [
                ("/var/run".to_owned(), volume("var-run"), true),
                (
                    "/home/runner/_work".to_owned(),
                    volume("home-runner-_work"),
                    true
                ),
                (
                    "/home/runner/externals".to_owned(),
                    volume("home-runner-externals"),
                    true
                ),
            ]
        );
    }

    #[test]
    fn labels_the_engine_as_its_runners_and_never_as_a_runner() {
        let body = engine_body(
            id(),
            &image("docker:29-dind"),
            &shares(),
            RestartPolicy::Never,
            RunnerLimits::none(),
        );
        let labels = body.labels.unwrap();

        assert_eq!(labels.get(labels::ENGINE_OF).map(String::as_str), Some(ID));
        assert!(!labels.contains_key(labels::MANAGED));
        assert!(labels::decode(&labels).is_err());
    }

    #[test]
    fn restarts_and_limits_the_engine_as_its_runner() {
        let limits = RunnerLimits::new(
            Some(CpuLimit::parse("1.5").unwrap()),
            Some(MemoryLimit::parse("2g").unwrap()),
        );
        for (restart, expected) in [
            (
                RestartPolicy::UnlessStopped,
                RestartPolicyNameEnum::UNLESS_STOPPED,
            ),
            (RestartPolicy::Never, RestartPolicyNameEnum::NO),
        ] {
            let host = engine_body(id(), &image("docker:29-dind"), &shares(), restart, limits)
                .host_config
                .unwrap();

            assert_eq!(host.restart_policy.unwrap().name, Some(expected));
            assert_eq!(host.nano_cpus, Some(1_500_000_000));
            assert_eq!(host.memory, Some(2 * 1024 * 1024 * 1024));
        }
        let unlimited = engine_body(
            id(),
            &image("docker:29-dind"),
            &shares(),
            RestartPolicy::Never,
            RunnerLimits::none(),
        )
        .host_config
        .unwrap();
        assert_eq!(unlimited.nano_cpus, None);
        assert_eq!(unlimited.memory, None);
    }

    #[test]
    fn tells_a_runner_started_before_its_engine_was() {
        let engine = "2026-12-12T13:50:01.230366597Z";

        assert!(left_behind("2026-12-12T13:48:57.668550096Z", engine));
        assert!(!left_behind("2026-12-12T13:50:02.1Z", engine));
        assert!(!left_behind(engine, engine));
    }

    #[test]
    fn orders_the_times_of_one_second_by_their_fractions_not_their_text() {
        // The engine drops the zeros a fraction ends with: `.23` is 230
        // milliseconds, before `.230366597`, though it is written after.
        assert!(left_behind(
            "2026-12-12T13:50:01.23Z",
            "2026-12-12T13:50:01.230366597Z"
        ));
        assert!(left_behind(
            "2026-12-12T13:50:01Z",
            "2026-12-12T13:50:01.000000001Z"
        ));
        assert!(!left_behind(
            "2026-12-12T13:50:01.5Z",
            "2026-12-12T13:50:01.25Z"
        ));
    }

    #[test]
    fn takes_times_it_cannot_read_for_nothing_amiss() {
        assert!(!left_behind("", "2026-12-12T13:50:01Z"));
        assert!(!left_behind("2026-12-12T13:50:01Z", "soon"));
        assert!(!left_behind(
            "0001-01-01T00:00:00Z",
            "2026-12-12T13:50:01+01:00"
        ));
    }
}
