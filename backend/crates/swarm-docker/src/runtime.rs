use std::collections::{BTreeSet, HashMap};
use std::time::SystemTime;

use async_trait::async_trait;
use bollard::Docker;
use bollard::container::LogOutput;
use bollard::errors::Error as DockerError;
use bollard::models::{
    ContainerCreateBody, ContainerInspectResponse, ContainerStateStatusEnum, HostConfig,
    RestartPolicy as DockerRestartPolicy, RestartPolicyNameEnum,
};
use bollard::query_parameters::{
    CreateContainerOptions, CreateImageOptions, InspectContainerOptions, ListContainersOptions,
    LogsOptionsBuilder, RemoveContainerOptions, StartContainerOptions, StopContainerOptions,
    WaitContainerOptions,
};
use futures_util::StreamExt;
use futures_util::future::join_all;
use swarm_application::ports::{
    LaunchSpec, PullProgress, RestartPolicy, RunnerRuntime, RuntimeError,
};
use swarm_domain::{
    ImageReference, LogLine, LogStream, LogTail, Runner, RunnerDefinition, RunnerId, RunnerStatus,
};

use crate::engine_socket::EngineSocket;
use crate::gpu_devices::GpuDevices;
use crate::labels;
use crate::pull_progress::LayerProgress;

/// What every runner's container is named, before its runner's id.
const CONTAINER_PREFIX: &str = "git-runner-swarm-";

/// What the container that finds the groups of a runner's GPUs is named,
/// before the runner's id.
const GPU_PROBE_PREFIX: &str = "git-runner-swarm-gpu-probe-";

/// Runs runners as containers of a Docker engine.
#[derive(Debug, Clone)]
pub struct DockerRuntime {
    docker: Docker,
    stop_timeout: i32,
    engine_socket: EngineSocket,
    gpus: GpuDevices,
}

impl DockerRuntime {
    /// How long a runner is given to stop cleanly before it is killed, in
    /// seconds: time for the runner to cancel a job it runs and tell its
    /// forge it is going offline.
    pub const DEFAULT_STOP_TIMEOUT: i32 = 30;

    /// Connects to the engine the way the Docker CLI does: at `DOCKER_HOST`
    /// if it is set, at the local socket otherwise. Nothing is sent until
    /// the runtime is first used; [`DockerRuntime::ping`] checks the engine
    /// answers.
    ///
    /// # Errors
    ///
    /// When `DOCKER_HOST` is not an address Docker can be reached at.
    pub fn connect() -> Result<Self, RuntimeError> {
        Docker::connect_with_defaults()
            .map(Self::new)
            .map_err(|error| RuntimeError::Unreachable(error.to_string()))
    }

    pub fn new(docker: Docker) -> Self {
        Self {
            docker,
            stop_timeout: Self::DEFAULT_STOP_TIMEOUT,
            engine_socket: EngineSocket::default(),
            gpus: GpuDevices::default(),
        }
    }

    /// The runtime, giving runners `seconds` to stop cleanly.
    #[must_use]
    pub fn with_stop_timeout(mut self, seconds: i32) -> Self {
        self.stop_timeout = seconds;
        self
    }

    /// The runtime, giving the jobs of runners that ask for the engine
    /// `socket`: Docker's own socket, with no group to join, unless told.
    #[must_use]
    pub fn with_engine_socket(mut self, socket: EngineSocket) -> Self {
        self.engine_socket = socket;
        self
    }

    /// The runtime, giving the jobs of runners that ask for the host's
    /// GPUs `gpus`: the Direct Rendering Infrastructure's devices, unless
    /// told.
    #[must_use]
    pub fn with_gpus(mut self, gpus: GpuDevices) -> Self {
        self.gpus = gpus;
        self
    }

    /// The runner a container runs, if the container exists and is a
    /// runner's. One whose labels cannot be read back is left out, with a
    /// warning, rather than failing every list it would be in.
    async fn inspect(&self, container: &str) -> Result<Option<Runner>, RuntimeError> {
        match self
            .docker
            .inspect_container(container, None::<InspectContainerOptions>)
            .await
        {
            Ok(inspected) => Ok(runner_from(&inspected)
                .inspect_err(|reason| {
                    tracing::warn!(
                        container,
                        "leaving out a container labelled as a runner's: {reason}"
                    );
                })
                .ok()),
            Err(error) if status_of(&error) == Some(404) => Ok(None),
            Err(error) => Err(engine_error(error)),
        }
    }

    /// The groups owning the device files of the GPUs runners are given,
    /// which a runner's user joins to use them.
    ///
    /// Docker gives a container the host's device files with the owners
    /// and modes they have on the host, and the groups owning them are
    /// the host's to know: the panel, often in a container of its own,
    /// does not see them. So a container of the runner's own `image`,
    /// given the same devices, lists their groups as the runner's will
    /// see them, and is removed. Its failing to be given the devices,
    /// as on a host without them, is the runner's failing to launch.
    async fn gpu_groups(
        &self,
        id: RunnerId,
        image: &ImageReference,
    ) -> Result<BTreeSet<u32>, RuntimeError> {
        if self.gpus.paths().is_empty() {
            return Ok(BTreeSet::new());
        }
        let name = format!("{GPU_PROBE_PREFIX}{id}");
        let options = CreateContainerOptions {
            name: Some(name.clone()),
            ..CreateContainerOptions::default()
        };
        self.docker
            .create_container(Some(options), gpu_probe_body(image, &self.gpus))
            .await
            .map_err(|error| self.gpu_error(&engine_error(error).to_string()))?;

        let groups = self.run_gpu_probe(&name).await;

        let remove = RemoveContainerOptions {
            force: true,
            ..RemoveContainerOptions::default()
        };
        if let Err(cleanup) = self.docker.remove_container(&name, Some(remove)).await {
            tracing::warn!(container = name, "could not remove a GPU probe: {cleanup}");
        }
        groups
    }

    /// Runs the probe `name` to its end, and reads the groups it listed.
    async fn run_gpu_probe(&self, name: &str) -> Result<BTreeSet<u32>, RuntimeError> {
        self.docker
            .start_container(name, None::<StartContainerOptions>)
            .await
            .map_err(|error| self.gpu_error(&engine_error(error).to_string()))?;
        let exited = self
            .docker
            .wait_container(name, None::<WaitContainerOptions>)
            .next()
            .await;
        let output = self.logged(name, "all").await.map_err(engine_error)?;
        match exited {
            Some(Ok(_)) => {}
            Some(Err(DockerError::DockerContainerWaitError { code, .. })) => {
                let said: Vec<&str> = output
                    .iter()
                    .filter(|line| line.stream() == LogStream::Err)
                    .map(LogLine::text)
                    .collect();
                return Err(self.gpu_error(&format!(
                    "listing their groups exited with {code}: {}",
                    said.join("; ")
                )));
            }
            Some(Err(error)) => return Err(engine_error(error)),
            None => {
                return Err(self.gpu_error("the engine did not say how listing their groups ended"));
            }
        }
        output
            .iter()
            .filter(|line| line.stream() == LogStream::Out)
            .map(|line| {
                line.text().trim().parse::<u32>().map_err(|_| {
                    self.gpu_error(&format!("listing their groups gave `{}`", line.text()))
                })
            })
            .collect()
    }

    /// A failure giving a runner the GPUs, saying which.
    fn gpu_error(&self, reason: &str) -> RuntimeError {
        RuntimeError::Failed(format!(
            "could not give the runner the host's GPUs ({}): {reason}",
            self.gpus
        ))
    }

    /// The latest lines a container logged, `tail` of them or `all`, from
    /// both its outputs, in the order they were written.
    async fn logged(&self, container: &str, tail: &str) -> Result<Vec<LogLine>, DockerError> {
        let options = LogsOptionsBuilder::new()
            .stdout(true)
            .stderr(true)
            .tail(tail)
            .build();
        let mut frames = self.docker.logs(container, Some(options));
        let mut lines = Vec::new();
        while let Some(frame) = frames.next().await {
            let (stream, message) = match frame? {
                LogOutput::StdOut { message } | LogOutput::Console { message } => {
                    (LogStream::Out, message)
                }
                LogOutput::StdErr { message } => (LogStream::Err, message),
                LogOutput::StdIn { .. } => continue,
            };
            lines.extend(lines_of(stream, &message));
        }
        Ok(lines)
    }
}

#[async_trait]
impl RunnerRuntime for DockerRuntime {
    async fn ping(&self) -> Result<(), RuntimeError> {
        self.docker.ping().await.map(drop).map_err(engine_error)
    }

    async fn ensure_image(&self, image: &ImageReference) -> Result<(), RuntimeError> {
        if self.has_image(image).await? {
            return Ok(());
        }
        tracing::info!(%image, "pulling the image, which the engine does not have");
        self.pull_image(image, &|_| {}).await
    }

    async fn launch(
        &self,
        runner: &RunnerDefinition,
        spec: &LaunchSpec,
    ) -> Result<Runner, RuntimeError> {
        let id = runner.id();
        let gpu_groups = if runner.gpu_access().is_host() {
            self.gpu_groups(id, &spec.image).await?
        } else {
            BTreeSet::new()
        };
        let name = container_name(id);
        let options = CreateContainerOptions {
            name: Some(name.clone()),
            ..CreateContainerOptions::default()
        };
        self.docker
            .create_container(
                Some(options),
                container_body(runner, spec, &self.engine_socket, &self.gpus, &gpu_groups),
            )
            .await
            .map_err(engine_error)?;

        if let Err(error) = self
            .docker
            .start_container(&name, None::<StartContainerOptions>)
            .await
        {
            // A runner that never started is not left behind half-made.
            let remove = RemoveContainerOptions {
                force: true,
                ..RemoveContainerOptions::default()
            };
            if let Err(cleanup) = self.docker.remove_container(&name, Some(remove)).await {
                tracing::warn!(
                    container = name,
                    "could not remove a runner that failed to start: {cleanup}"
                );
            }
            return Err(engine_error(error));
        }

        self.inspect(&name).await?.ok_or(RuntimeError::NotFound(id))
    }

    async fn list(&self) -> Result<Vec<Runner>, RuntimeError> {
        let options = ListContainersOptions {
            all: true,
            filters: Some(HashMap::from([(
                "label".to_owned(),
                vec![format!("{}=true", labels::MANAGED)],
            )])),
            ..ListContainersOptions::default()
        };
        let containers = self
            .docker
            .list_containers(Some(options))
            .await
            .map_err(engine_error)?;

        let inspected = join_all(
            containers
                .iter()
                .filter_map(|container| container.id.as_deref())
                .map(|id| self.inspect(id)),
        )
        .await;
        inspected
            .into_iter()
            .filter_map(Result::transpose)
            .collect()
    }

    async fn find(&self, id: RunnerId) -> Result<Option<Runner>, RuntimeError> {
        self.inspect(&container_name(id)).await
    }

    async fn start(&self, id: RunnerId) -> Result<(), RuntimeError> {
        let started = self
            .docker
            .start_container(&container_name(id), None::<StartContainerOptions>)
            .await;
        unless_already_done(id, started)
    }

    async fn stop(&self, id: RunnerId) -> Result<(), RuntimeError> {
        let options = StopContainerOptions {
            t: Some(self.stop_timeout),
            signal: None,
        };
        let stopped = self
            .docker
            .stop_container(&container_name(id), Some(options))
            .await;
        unless_already_done(id, stopped)
    }

    async fn remove(&self, id: RunnerId) -> Result<(), RuntimeError> {
        let options = RemoveContainerOptions {
            force: true,
            v: true,
            ..RemoveContainerOptions::default()
        };
        self.docker
            .remove_container(&container_name(id), Some(options))
            .await
            .map_err(|error| runner_error(id, error))
    }

    /// The container's latest lines, from both its outputs, in the order
    /// they were written.
    async fn logs(&self, id: RunnerId, tail: LogTail) -> Result<Vec<LogLine>, RuntimeError> {
        let mut lines = self
            .logged(&container_name(id), &tail.lines().to_string())
            .await
            .map_err(|error| runner_error(id, error))?;
        let beyond = lines.len().saturating_sub(tail.lines() as usize);
        lines.drain(..beyond);
        Ok(lines)
    }

    async fn has_image(&self, image: &ImageReference) -> Result<bool, RuntimeError> {
        match self.docker.inspect_image(image.as_str()).await {
            Ok(_) => Ok(true),
            Err(error) if status_of(&error) == Some(404) => Ok(false),
            Err(error) => Err(engine_error(error)),
        }
    }

    /// Asks the engine to pull the image, which it does whether or not
    /// it has it: an image it has is checked against its registry, and
    /// fetched again if its tag has moved. How far along the pull is, is
    /// worked out from what the engine says of each layer as it goes:
    /// see [`LayerProgress`].
    async fn pull_image(
        &self,
        image: &ImageReference,
        progress: &(dyn Fn(PullProgress) + Send + Sync),
    ) -> Result<(), RuntimeError> {
        let mut layers = LayerProgress::default();
        let mut steps = self
            .docker
            .create_image(Some(pull_options(image)), None, None);
        while let Some(step) = steps.next().await {
            let step = step.map_err(|error| unpulled(image, error))?;
            if let Some(further) = layers.advance(&step) {
                progress(further);
            }
        }
        Ok(())
    }
}

/// The lines in what a container wrote at once, without their breaks: as
/// text, any byte that is not UTF-8 replaced, and a trailing break ending
/// the last line rather than starting an empty one.
fn lines_of(stream: LogStream, written: &[u8]) -> Vec<LogLine> {
    let text = String::from_utf8_lossy(written);
    let text = text.strip_suffix('\n').unwrap_or(&text);
    if text.is_empty() {
        return Vec::new();
    }
    text.split('\n')
        .map(|line| LogLine::new(stream, line.strip_suffix('\r').unwrap_or(line)))
        .collect()
}

/// The name of the container a runner runs in.
pub(crate) fn container_name(id: RunnerId) -> String {
    format!("{CONTAINER_PREFIX}{id}")
}

/// The container a runner runs in, as its launch spec says, with its
/// definition in its labels, limited as the definition asks, given the
/// engine's `socket` (and its group) only if the definition asks for the
/// engine, and the `gpus` (and their groups, `gpu_groups`) only if it asks
/// for the host's GPUs. Docker's own init runs as PID 1, to reap what jobs
/// leave behind and pass signals on to the runner.
fn container_body(
    runner: &RunnerDefinition,
    spec: &LaunchSpec,
    socket: &EngineSocket,
    gpus: &GpuDevices,
    gpu_groups: &BTreeSet<u32>,
) -> ContainerCreateBody {
    let limits = runner.limits();
    let engine = runner.engine_access().is_host();
    let gpu = runner.gpu_access().is_host();
    let groups: BTreeSet<u32> = socket
        .group()
        .filter(|_| engine)
        .into_iter()
        .chain(gpu_groups.iter().copied().filter(|_| gpu))
        .collect();
    let mut env: Vec<String> = spec
        .environment
        .iter()
        .map(|variable| format!("{}={}", variable.name(), variable.value()))
        .collect();
    if gpu && gpus.nvidia() {
        // Every capability of NVIDIA's driver, graphics and video as well
        // as compute, where the toolkit gives only compute by default.
        env.push("NVIDIA_DRIVER_CAPABILITIES=all".to_owned());
    }
    ContainerCreateBody {
        image: Some(spec.image.to_string()),
        cmd: (!spec.command.is_empty()).then(|| spec.command.clone()),
        env: Some(env),
        labels: Some(labels::encode(runner)),
        host_config: Some(HostConfig {
            init: Some(true),
            restart_policy: Some(DockerRestartPolicy {
                name: Some(match spec.restart {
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
            binds: engine.then(|| vec![socket.bind()]),
            devices: Some(gpus.mappings()).filter(|devices| gpu && !devices.is_empty()),
            device_requests: Some(gpus.requests()).filter(|requests| gpu && !requests.is_empty()),
            group_add: (!groups.is_empty())
                .then(|| groups.iter().map(ToString::to_string).collect()),
            ..HostConfig::default()
        }),
        ..ContainerCreateBody::default()
    }
}

/// The container that lists the groups owning the GPUs' device files: a
/// container of `image` given the devices, finding each device file in
/// them and printing its group's id, one a line. `find` and `stat` are
/// all it takes of the image, GNU's or `BusyBox`'s alike.
fn gpu_probe_body(image: &ImageReference, gpus: &GpuDevices) -> ContainerCreateBody {
    let mut find = gpus.paths().to_vec();
    find.extend(
        ["-type", "c", "-exec", "stat", "-c", "%g", "{}", "+"]
            .into_iter()
            .map(str::to_owned),
    );
    ContainerCreateBody {
        image: Some(image.to_string()),
        entrypoint: Some(vec!["find".to_owned()]),
        cmd: Some(find),
        network_disabled: Some(true),
        host_config: Some(HostConfig {
            devices: Some(gpus.mappings()),
            network_mode: Some("none".to_owned()),
            ..HostConfig::default()
        }),
        ..ContainerCreateBody::default()
    }
}

/// What to ask the engine to pull for `image`: its name and tag, `latest`
/// when it has none, since asking for a name without a tag pulls every tag
/// there is. A reference by digest is asked for as it is.
fn pull_options(image: &ImageReference) -> CreateImageOptions {
    let reference = image.as_str();
    let name_start = reference.rfind('/').map_or(0, |at| at + 1);
    let (from_image, tag) = if reference.contains('@') {
        (reference, None)
    } else if let Some(colon) = reference[name_start..].rfind(':') {
        let at = name_start + colon;
        (&reference[..at], Some(&reference[at + 1..]))
    } else {
        (reference, Some("latest"))
    };
    CreateImageOptions {
        from_image: Some(from_image.to_owned()),
        tag: tag.map(str::to_owned),
        ..CreateImageOptions::default()
    }
}

/// The runner a container runs, read from what the engine says of it.
fn runner_from(container: &ContainerInspectResponse) -> Result<Runner, String> {
    let config = container
        .config
        .as_ref()
        .ok_or("the engine says nothing of its configuration")?;
    let no_labels = HashMap::new();
    let definition = labels::decode(config.labels.as_ref().unwrap_or(&no_labels))
        .map_err(|error| error.to_string())?;
    let image = ImageReference::new(config.image.clone().unwrap_or_default())
        .map_err(|error| error.to_string())?;
    let state = container.state.as_ref();
    let status = status_from(state.and_then(|state| state.status));
    let created_at = container
        .created
        .map_or(SystemTime::UNIX_EPOCH, SystemTime::from);

    // A container being restarted has exited, and why it did is what tells
    // a runner restarted after a crash from one that cannot register.
    let runner = Runner::new(definition, image, status, created_at);
    Ok(match (status, state.and_then(|state| state.exit_code)) {
        (RunnerStatus::Exited | RunnerStatus::Restarting | RunnerStatus::Dead, Some(code)) => {
            runner.with_exit_code(code)
        }
        _ => runner,
    })
}

/// A container's state, as a runner's. One still stopping is running
/// until it has stopped; one being removed is as good as dead.
fn status_from(status: Option<ContainerStateStatusEnum>) -> RunnerStatus {
    match status {
        Some(ContainerStateStatusEnum::CREATED) => RunnerStatus::Created,
        Some(ContainerStateStatusEnum::RUNNING | ContainerStateStatusEnum::STOPPING) => {
            RunnerStatus::Running
        }
        Some(ContainerStateStatusEnum::RESTARTING) => RunnerStatus::Restarting,
        Some(ContainerStateStatusEnum::PAUSED) => RunnerStatus::Paused,
        Some(ContainerStateStatusEnum::DEAD | ContainerStateStatusEnum::REMOVING) => {
            RunnerStatus::Dead
        }
        Some(ContainerStateStatusEnum::EXITED | ContainerStateStatusEnum::EMPTY) | None => {
            RunnerStatus::Exited
        }
    }
}

fn status_of(error: &DockerError) -> Option<u16> {
    match error {
        DockerError::DockerResponseServerError { status_code, .. } => Some(*status_code),
        _ => None,
    }
}

/// A failure of the engine, as the application tells failures apart: an
/// engine that could not be reached, or one that answered with a refusal.
fn engine_error(error: DockerError) -> RuntimeError {
    match error {
        DockerError::DockerResponseServerError { message, .. } => RuntimeError::Failed(message),
        DockerError::SocketNotFoundError(_)
        | DockerError::IOError { .. }
        | DockerError::HyperLegacyError { .. }
        | DockerError::HyperResponseError { .. }
        | DockerError::RequestTimeoutError => RuntimeError::Unreachable(error.to_string()),
        other => RuntimeError::Failed(other.to_string()),
    }
}

/// A failure pulling `image`, with the reason the engine gives, which is
/// its registry's when the registry refused.
fn unpulled(image: &ImageReference, error: DockerError) -> RuntimeError {
    RuntimeError::ImageUnavailable {
        image: image.clone(),
        reason: match error {
            DockerError::DockerResponseServerError { message, .. } => message,
            DockerError::DockerStreamError { error } => error,
            other => other.to_string(),
        },
    }
}

/// A failure acting on a runner's container, where a container that is not
/// there means a runner that is not.
fn runner_error(id: RunnerId, error: DockerError) -> RuntimeError {
    if status_of(&error) == Some(404) {
        RuntimeError::NotFound(id)
    } else {
        engine_error(error)
    }
}

/// Starting a running container, or stopping a stopped one, is answered
/// 304 Not Modified: done already, which is all that was asked.
fn unless_already_done(id: RunnerId, result: Result<(), DockerError>) -> Result<(), RuntimeError> {
    match result {
        Err(error) if status_of(&error) == Some(304) => Ok(()),
        other => other.map_err(|error| runner_error(id, error)),
    }
}

#[cfg(test)]
mod tests {
    use bollard::models::{ContainerConfig, ContainerState};
    use swarm_application::ports::EnvironmentVariable;
    use swarm_domain::{
        CpuLimit, EngineAccess, Forge, GpuAccess, MemoryLimit, RunnerLabels, RunnerLifecycle,
        RunnerLimits, RunnerName, RunnerScope,
    };

    use super::*;

    fn definition() -> RunnerDefinition {
        RunnerDefinition::new(
            RunnerId::generate(),
            Forge::GitHub,
            RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
            RunnerName::new("builder").unwrap(),
            RunnerLabels::default(),
            RunnerLifecycle::Persistent,
        )
    }

    fn spec(restart: RestartPolicy) -> LaunchSpec {
        LaunchSpec {
            image: ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
            command: vec![
                "bash".to_owned(),
                "-c".to_owned(),
                "exec ./run.sh".to_owned(),
            ],
            environment: vec![
                EnvironmentVariable::plain("RUNNER_NAME", "builder"),
                EnvironmentVariable::secret("RUNNER_TOKEN", "AESOHC2S"),
            ],
            restart,
        }
    }

    /// The container of a runner given the engine's `socket`, and the
    /// GPUs the panel gives unless told otherwise, of no group.
    fn body(
        runner: &RunnerDefinition,
        spec: &LaunchSpec,
        socket: &EngineSocket,
    ) -> ContainerCreateBody {
        container_body(
            runner,
            spec,
            socket,
            &GpuDevices::default(),
            &BTreeSet::new(),
        )
    }

    fn pulled(reference: &str) -> (Option<String>, Option<String>) {
        let options = pull_options(&ImageReference::new(reference).unwrap());
        (options.from_image, options.tag)
    }

    fn inspected(definition: &RunnerDefinition, state: ContainerState) -> ContainerInspectResponse {
        ContainerInspectResponse {
            config: Some(ContainerConfig {
                image: Some("ghcr.io/actions/actions-runner:latest".to_owned()),
                labels: Some(labels::encode(definition)),
                ..ContainerConfig::default()
            }),
            state: Some(state),
            ..ContainerInspectResponse::default()
        }
    }

    #[test]
    fn names_a_runners_container_after_its_id() {
        let id: RunnerId = "67e55044-10b1-426f-9247-bb680e5fe0c8".parse().unwrap();

        assert_eq!(
            container_name(id),
            "git-runner-swarm-67e55044-10b1-426f-9247-bb680e5fe0c8"
        );
    }

    #[test]
    fn creates_the_container_as_the_spec_says() {
        let definition = definition();

        let body = body(
            &definition,
            &spec(RestartPolicy::UnlessStopped),
            &EngineSocket::default(),
        );

        assert_eq!(
            body.image.as_deref(),
            Some("ghcr.io/actions/actions-runner:latest")
        );
        assert_eq!(body.cmd.unwrap(), ["bash", "-c", "exec ./run.sh"]);
        assert_eq!(
            body.env.unwrap(),
            ["RUNNER_NAME=builder", "RUNNER_TOKEN=AESOHC2S"]
        );
        assert_eq!(labels::decode(&body.labels.unwrap()).unwrap(), definition);
    }

    #[test]
    fn limits_the_container_as_the_runner_asks() {
        let definition = definition().with_limits(RunnerLimits::new(
            Some(CpuLimit::parse("1.5").unwrap()),
            Some(MemoryLimit::parse("512m").unwrap()),
        ));

        let host = body(
            &definition,
            &spec(RestartPolicy::Never),
            &EngineSocket::default(),
        )
        .host_config
        .unwrap();

        assert_eq!(host.nano_cpus, Some(1_500_000_000));
        assert_eq!(host.memory, Some(512 * 1024 * 1024));
    }

    #[test]
    fn leaves_the_container_unlimited_unless_asked() {
        let host = body(
            &definition(),
            &spec(RestartPolicy::Never),
            &EngineSocket::default(),
        )
        .host_config
        .unwrap();

        assert_eq!(host.nano_cpus, None);
        assert_eq!(host.memory, None);
    }

    #[test]
    fn gives_the_engine_to_a_runner_that_asks_for_it() {
        let definition = definition().with_engine_access(EngineAccess::Host);
        let socket = EngineSocket::new("/var/run/docker.sock", Some(967));

        let host = body(&definition, &spec(RestartPolicy::Never), &socket)
            .host_config
            .unwrap();

        assert_eq!(
            host.binds,
            Some(vec!["/var/run/docker.sock:/var/run/docker.sock".to_owned()])
        );
        assert_eq!(host.group_add, Some(vec!["967".to_owned()]));
    }

    #[test]
    fn mounts_the_engine_without_a_group_when_its_group_is_unknown() {
        let definition = definition().with_engine_access(EngineAccess::Host);

        let host = body(
            &definition,
            &spec(RestartPolicy::Never),
            &EngineSocket::default(),
        )
        .host_config
        .unwrap();

        assert!(host.binds.is_some());
        assert_eq!(host.group_add, None);
    }

    #[test]
    fn gives_an_isolated_runner_no_engine() {
        let socket = EngineSocket::new("/var/run/docker.sock", Some(967));

        let host = body(&definition(), &spec(RestartPolicy::Never), &socket)
            .host_config
            .unwrap();

        assert_eq!(host.binds, None);
        assert_eq!(host.group_add, None);
    }

    #[test]
    fn gives_the_gpus_and_their_groups_to_a_runner_that_asks_for_them() {
        let definition = definition().with_gpu_access(GpuAccess::Host);
        let gpus = GpuDevices::parse("/dev/dri,/dev/kfd").unwrap();

        let body = container_body(
            &definition,
            &spec(RestartPolicy::Never),
            &EngineSocket::default(),
            &gpus,
            &BTreeSet::from([989, 985]),
        );
        let host = body.host_config.unwrap();

        assert_eq!(host.devices, Some(gpus.mappings()));
        assert_eq!(host.device_requests, None);
        assert_eq!(
            host.group_add,
            Some(vec!["985".to_owned(), "989".to_owned()])
        );
        assert!(
            !body
                .env
                .unwrap()
                .iter()
                .any(|variable| variable.starts_with("NVIDIA_"))
        );
    }

    #[test]
    fn joins_the_engines_group_and_the_gpus_once_each() {
        let definition = definition()
            .with_engine_access(EngineAccess::Host)
            .with_gpu_access(GpuAccess::Host);

        let host = container_body(
            &definition,
            &spec(RestartPolicy::Never),
            &EngineSocket::new("/var/run/docker.sock", Some(967)),
            &GpuDevices::default(),
            &BTreeSet::from([967, 44]),
        )
        .host_config
        .unwrap();

        assert_eq!(
            host.group_add,
            Some(vec!["44".to_owned(), "967".to_owned()])
        );
    }

    #[test]
    fn asks_for_nvidias_gpus_with_every_capability_of_their_driver() {
        let definition = definition().with_gpu_access(GpuAccess::Host);
        let gpus = GpuDevices::parse("nvidia").unwrap();

        let body = container_body(
            &definition,
            &spec(RestartPolicy::Never),
            &EngineSocket::default(),
            &gpus,
            &BTreeSet::new(),
        );
        let host = body.host_config.unwrap();

        assert_eq!(host.device_requests, Some(gpus.requests()));
        assert_eq!(host.devices, None);
        assert_eq!(host.group_add, None);
        assert!(
            body.env
                .unwrap()
                .contains(&"NVIDIA_DRIVER_CAPABILITIES=all".to_owned())
        );
    }

    #[test]
    fn gives_a_runner_that_does_not_ask_for_them_no_gpus() {
        let gpus = GpuDevices::parse("/dev/dri,nvidia").unwrap();

        let body = container_body(
            &definition(),
            &spec(RestartPolicy::Never),
            &EngineSocket::default(),
            &gpus,
            &BTreeSet::from([44]),
        );
        let host = body.host_config.unwrap();

        assert_eq!(host.devices, None);
        assert_eq!(host.device_requests, None);
        assert_eq!(host.group_add, None);
        assert_eq!(body.env.unwrap().len(), 2);
    }

    #[test]
    fn probes_the_gpus_groups_with_find_and_stat_offline() {
        let image = ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap();
        let gpus = GpuDevices::parse("/dev/dri,/dev/kfd,nvidia").unwrap();

        let body = gpu_probe_body(&image, &gpus);
        let host = body.host_config.unwrap();

        assert_eq!(body.image.as_deref(), Some(image.as_str()));
        assert_eq!(body.entrypoint.unwrap(), ["find"]);
        assert_eq!(
            body.cmd.unwrap(),
            [
                "/dev/dri", "/dev/kfd", "-type", "c", "-exec", "stat", "-c", "%g", "{}", "+"
            ]
        );
        assert_eq!(body.labels, None);
        assert_eq!(body.network_disabled, Some(true));
        assert_eq!(host.devices, Some(gpus.mappings()));
        assert_eq!(host.device_requests, None);
    }

    #[test]
    fn splits_what_a_container_wrote_into_lines() {
        let lines = lines_of(LogStream::Err, b"first\r\nsecond\n\nfourth\n");

        let texts: Vec<&str> = lines.iter().map(LogLine::text).collect();
        assert_eq!(texts, ["first", "second", "", "fourth"]);
        assert!(lines.iter().all(|line| line.stream() == LogStream::Err));
    }

    #[test]
    fn keeps_a_line_written_without_a_break_and_nothing_of_nothing() {
        let lines = lines_of(LogStream::Out, b"Listening for Jobs");

        assert_eq!(lines, [LogLine::new(LogStream::Out, "Listening for Jobs")]);
        assert_eq!(lines_of(LogStream::Out, b""), []);
        assert_eq!(lines_of(LogStream::Out, b"\n"), []);
    }

    #[test]
    fn reads_what_is_not_utf8_without_failing() {
        let lines = lines_of(LogStream::Out, b"caf\xe9\n");

        assert_eq!(lines[0].text(), "caf\u{fffd}");
    }

    #[test]
    fn runs_the_images_own_command_when_the_spec_gives_none() {
        let mut spec = spec(RestartPolicy::Never);
        spec.command.clear();

        assert_eq!(
            body(&definition(), &spec, &EngineSocket::default()).cmd,
            None
        );
    }

    #[test]
    fn runs_an_init_and_the_restart_policy_the_spec_asks_for() {
        for (restart, expected) in [
            (
                RestartPolicy::UnlessStopped,
                RestartPolicyNameEnum::UNLESS_STOPPED,
            ),
            (RestartPolicy::Never, RestartPolicyNameEnum::NO),
        ] {
            let host = body(&definition(), &spec(restart), &EngineSocket::default())
                .host_config
                .unwrap();

            assert_eq!(host.init, Some(true));
            assert_eq!(host.restart_policy.unwrap().name, Some(expected));
        }
    }

    #[test]
    fn pulls_the_tag_an_image_names() {
        assert_eq!(
            pulled("ghcr.io/actions/actions-runner:2.338.2"),
            (
                Some("ghcr.io/actions/actions-runner".to_owned()),
                Some("2.338.2".to_owned())
            )
        );
    }

    #[test]
    fn pulls_latest_of_an_image_naming_no_tag() {
        assert_eq!(
            pulled("busybox"),
            (Some("busybox".to_owned()), Some("latest".to_owned()))
        );
        assert_eq!(
            pulled("registry.lan:5000/runner"),
            (
                Some("registry.lan:5000/runner".to_owned()),
                Some("latest".to_owned())
            )
        );
    }

    #[test]
    fn pulls_an_image_named_by_digest_as_it_is() {
        let reference =
            "busybox@sha256:0000000000000000000000000000000000000000000000000000000000000000";

        assert_eq!(pulled(reference), (Some(reference.to_owned()), None));
    }

    #[test]
    fn reads_the_runner_a_container_runs() {
        let definition = definition();
        let state = ContainerState {
            status: Some(ContainerStateStatusEnum::RUNNING),
            exit_code: Some(0),
            ..ContainerState::default()
        };

        let runner = runner_from(&inspected(&definition, state)).unwrap();

        assert_eq!(runner.definition(), &definition);
        assert_eq!(
            runner.image().as_str(),
            "ghcr.io/actions/actions-runner:latest"
        );
        assert_eq!(runner.status(), RunnerStatus::Running);
        assert_eq!(runner.exit_code(), None);
    }

    #[test]
    fn keeps_the_code_a_stopped_container_exited_with() {
        let state = ContainerState {
            status: Some(ContainerStateStatusEnum::EXITED),
            exit_code: Some(1),
            ..ContainerState::default()
        };

        let runner = runner_from(&inspected(&definition(), state)).unwrap();

        assert_eq!(runner.status(), RunnerStatus::Exited);
        assert_eq!(runner.exit_code(), Some(1));
    }

    #[test]
    fn keeps_the_code_a_restarting_container_last_exited_with() {
        let state = ContainerState {
            status: Some(ContainerStateStatusEnum::RESTARTING),
            exit_code: Some(1),
            ..ContainerState::default()
        };

        let runner = runner_from(&inspected(&definition(), state)).unwrap();

        assert_eq!(runner.status(), RunnerStatus::Restarting);
        assert_eq!(runner.exit_code(), Some(1));
    }

    #[test]
    fn refuses_a_container_whose_labels_are_not_a_runners() {
        let container = ContainerInspectResponse {
            config: Some(ContainerConfig {
                image: Some("busybox".to_owned()),
                ..ContainerConfig::default()
            }),
            ..ContainerInspectResponse::default()
        };

        assert!(runner_from(&container).is_err());
    }

    #[test]
    fn reads_each_container_state_as_a_runners() {
        for (state, expected) in [
            (ContainerStateStatusEnum::CREATED, RunnerStatus::Created),
            (ContainerStateStatusEnum::RUNNING, RunnerStatus::Running),
            (ContainerStateStatusEnum::STOPPING, RunnerStatus::Running),
            (
                ContainerStateStatusEnum::RESTARTING,
                RunnerStatus::Restarting,
            ),
            (ContainerStateStatusEnum::PAUSED, RunnerStatus::Paused),
            (ContainerStateStatusEnum::EXITED, RunnerStatus::Exited),
            (ContainerStateStatusEnum::REMOVING, RunnerStatus::Dead),
            (ContainerStateStatusEnum::DEAD, RunnerStatus::Dead),
        ] {
            assert_eq!(status_from(Some(state)), expected, "{state:?}");
        }
    }

    #[test]
    fn takes_a_missing_container_for_a_missing_runner() {
        let id = RunnerId::generate();
        let error = DockerError::DockerResponseServerError {
            status_code: 404,
            message: "No such container".to_owned(),
        };

        assert!(
            matches!(runner_error(id, error), RuntimeError::NotFound(missing) if missing == id)
        );
    }

    #[test]
    fn takes_not_modified_for_done_already() {
        let error = DockerError::DockerResponseServerError {
            status_code: 304,
            message: String::new(),
        };

        assert!(unless_already_done(RunnerId::generate(), Err(error)).is_ok());
    }

    #[test]
    fn tells_an_engine_that_refused_from_one_out_of_reach() {
        let refused = DockerError::DockerResponseServerError {
            status_code: 409,
            message: "Conflict".to_owned(),
        };
        let out_of_reach = DockerError::SocketNotFoundError("/var/run/docker.sock".to_owned());

        assert!(
            matches!(engine_error(refused), RuntimeError::Failed(message) if message == "Conflict")
        );
        assert!(matches!(
            engine_error(out_of_reach),
            RuntimeError::Unreachable(_)
        ));
    }

    #[test]
    fn says_why_an_image_could_not_be_pulled_in_the_engines_words() {
        let image = ImageReference::new("ghcr.io/otsobide/no-such-image:never").unwrap();
        let refused = DockerError::DockerResponseServerError {
            status_code: 500,
            message: "error from registry: denied".to_owned(),
        };
        let cut_short = DockerError::DockerStreamError {
            error: "unexpected EOF".to_owned(),
        };

        for (error, said) in [
            (refused, "error from registry: denied"),
            (cut_short, "unexpected EOF"),
        ] {
            let RuntimeError::ImageUnavailable {
                image: unpulled,
                reason,
            } = unpulled(&image, error)
            else {
                panic!("not an image that could not be pulled");
            };
            assert_eq!(unpulled, image);
            assert_eq!(reason, said);
        }
    }
}
