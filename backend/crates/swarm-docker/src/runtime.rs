use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::SystemTime;

use async_trait::async_trait;
use bollard::Docker;
use bollard::errors::Error as DockerError;
use bollard::models::{
    ContainerCreateBody, ContainerInspectResponse, ContainerStateStatusEnum, HostConfig,
    RestartPolicy as DockerRestartPolicy, RestartPolicyNameEnum,
};
use bollard::query_parameters::{
    CreateContainerOptions, CreateImageOptions, InspectContainerOptions, ListContainersOptions,
    ListVolumesOptions, LogsOptionsBuilder, RemoveContainerOptions, RemoveVolumeOptions,
    RestartContainerOptions, StartContainerOptions, StopContainerOptions, WaitContainerOptions,
};
use futures_util::future::{self, join_all};
use futures_util::lock::Mutex;
use futures_util::{StreamExt, TryStreamExt};
use swarm_application::ports::{
    LaunchSpec, LogLines, LogRead, OwnEngine, PullProgress, RestartPolicy, RunnerRuntime,
    RuntimeError,
};
use swarm_domain::{
    ImageReference, LogLine, LogStream, LogTail, Runner, RunnerDefinition, RunnerId, RunnerStatus,
};

use crate::engine_socket::EngineSocket;
use crate::gpu_devices::GpuDevices;
use crate::labels;
use crate::log_lines::lines_of;
use crate::own_engine;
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
    /// The image the engines of runners' own run.
    engine_image: ImageReference,
    /// Held while the runners their own engines left behind are restarted,
    /// so that lists asked for at once do not restart one twice.
    rejoining: Arc<Mutex<()>>,
}

impl DockerRuntime {
    /// How long a runner is given to stop cleanly before it is killed, in
    /// seconds: time for the runner to cancel a job it runs and tell its
    /// forge it is going offline.
    pub const DEFAULT_STOP_TIMEOUT: i32 = 30;

    /// The image the engine of a runner's own runs, unless told: Docker's
    /// own image of its engine in a container, of one major version.
    pub const DEFAULT_ENGINE_IMAGE: &'static str = own_engine::DEFAULT_IMAGE;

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
            engine_image: own_engine::default_image(),
            rejoining: Arc::new(Mutex::new(())),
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

    /// The runtime, running the engines of the runners given one of their
    /// own from `image`: Docker's own image of its engine in a container,
    /// or one that is started the same way.
    #[must_use]
    pub fn with_engine_image(mut self, image: ImageReference) -> Self {
        self.engine_image = image;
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
    /// both its outputs, in the order they were written, each with the
    /// time Docker logged it at.
    async fn logged(&self, container: &str, tail: &str) -> Result<Vec<LogLine>, DockerError> {
        let options = LogsOptionsBuilder::new()
            .stdout(true)
            .stderr(true)
            .timestamps(true)
            .tail(tail)
            .build();
        lines_of(self.docker.logs(container, Some(options)))
            .try_collect()
            .await
    }

    /// Makes the engine of `runner`'s own, short of starting it: pulls
    /// its image if the engine lacks it, makes the volumes it shares with
    /// the runner as `shares` says, prepares them, and creates its
    /// container. What a failure leaves is the caller's to remove.
    async fn create_own_engine(
        &self,
        runner: &RunnerDefinition,
        spec: &LaunchSpec,
        shares: &OwnEngine,
    ) -> Result<(), RuntimeError> {
        let id = runner.id();
        self.ensure_image(&self.engine_image).await?;
        for volume in own_engine::volumes(id, shares) {
            self.docker
                .create_volume(volume)
                .await
                .map_err(own_engine_error)?;
        }
        self.prepare_engine_volumes(id, &spec.image, shares).await?;
        let options = CreateContainerOptions {
            name: Some(own_engine::container_name(id)),
            ..CreateContainerOptions::default()
        };
        let body = own_engine::engine_body(
            id,
            &self.engine_image,
            shares,
            spec.restart,
            runner.limits(),
        );
        self.docker
            .create_container(Some(options), body)
            .await
            .map_err(own_engine_error)?;
        Ok(())
    }

    /// Prepares the volumes a runner shares with the engine of its own,
    /// with a container of the runner's own `image`: creating it has
    /// Docker fill the volumes with what the image has at their paths,
    /// and running it gives the shared directories to the runner's user,
    /// whom a new volume is not owned by. It is removed whatever it did.
    async fn prepare_engine_volumes(
        &self,
        id: RunnerId,
        image: &ImageReference,
        shares: &OwnEngine,
    ) -> Result<(), RuntimeError> {
        let name = own_engine::setup_name(id);
        let options = CreateContainerOptions {
            name: Some(name.clone()),
            ..CreateContainerOptions::default()
        };
        self.docker
            .create_container(Some(options), own_engine::setup_body(id, image, shares))
            .await
            .map_err(own_engine_error)?;

        let prepared = if shares.shared.is_empty() {
            Ok(())
        } else {
            self.run_engine_setup(&name).await
        };

        let remove = RemoveContainerOptions {
            force: true,
            ..RemoveContainerOptions::default()
        };
        if let Err(cleanup) = self.docker.remove_container(&name, Some(remove)).await {
            tracing::warn!(
                container = name,
                "could not remove what prepared the volumes of a runner's own engine: {cleanup}"
            );
        }
        prepared
    }

    /// Runs the container `name`, which gives a runner's user the
    /// directories it shares with its engine, to its end.
    async fn run_engine_setup(&self, name: &str) -> Result<(), RuntimeError> {
        self.docker
            .start_container(name, None::<StartContainerOptions>)
            .await
            .map_err(own_engine_error)?;
        let exited = self
            .docker
            .wait_container(name, None::<WaitContainerOptions>)
            .next()
            .await;
        match exited {
            Some(Ok(_)) => Ok(()),
            Some(Err(DockerError::DockerContainerWaitError { code, .. })) => {
                let output = self.logged(name, "all").await.map_err(engine_error)?;
                let said: Vec<&str> = output
                    .iter()
                    .filter(|line| line.stream() == LogStream::Err)
                    .map(LogLine::text)
                    .collect();
                Err(RuntimeError::Failed(format!(
                    "{OWN_ENGINE_FAILED}: giving the runner's user its work directories exited with {code}: {}",
                    said.join("; ")
                )))
            }
            Some(Err(error)) => Err(own_engine_error(error)),
            None => Err(RuntimeError::Failed(format!(
                "{OWN_ENGINE_FAILED}: the engine did not say how preparing its volumes ended"
            ))),
        }
    }

    /// Starts the engine of the runner `id`'s own, if it has one. A
    /// runner without one has nothing to start, which is not a failure.
    async fn start_own_engine(&self, id: RunnerId) -> Result<(), RuntimeError> {
        let started = self
            .docker
            .start_container(
                &own_engine::container_name(id),
                None::<StartContainerOptions>,
            )
            .await;
        match started {
            Err(error) if !matches!(status_of(&error), Some(304 | 404)) => {
                Err(own_engine_error(error))
            }
            _ => Ok(()),
        }
    }

    /// Stops the engine of the runner `id`'s own, if it has one, giving
    /// it the time a runner is given: an engine stops the containers it
    /// runs before it stops itself.
    async fn stop_own_engine(&self, id: RunnerId) -> Result<(), RuntimeError> {
        let options = StopContainerOptions {
            t: Some(self.stop_timeout),
            signal: None,
        };
        let stopped = self
            .docker
            .stop_container(&own_engine::container_name(id), Some(options))
            .await;
        match stopped {
            Err(error) if !matches!(status_of(&error), Some(304 | 404)) => Err(engine_error(error)),
            _ => Ok(()),
        }
    }

    /// Removes what makes up the engine of the runner `id`'s own: its
    /// container, with every image, container and volume the runner's
    /// jobs left in it; the container that prepares its volumes, had it
    /// been left behind; and the volumes it shared with the runner, whose
    /// container must be gone by now. Answers whether there was anything
    /// to remove: a runner given no engine of its own has none of it.
    async fn discard_own_engine(&self, id: RunnerId) -> Result<bool, RuntimeError> {
        let mut found = false;
        for container in [own_engine::container_name(id), own_engine::setup_name(id)] {
            let options = RemoveContainerOptions {
                force: true,
                v: true,
                ..RemoveContainerOptions::default()
            };
            match self
                .docker
                .remove_container(&container, Some(options))
                .await
            {
                Ok(()) => found = true,
                Err(error) if status_of(&error) == Some(404) => {}
                Err(error) => return Err(engine_error(error)),
            }
        }
        let options = ListVolumesOptions {
            filters: Some(HashMap::from([(
                "label".to_owned(),
                vec![format!("{}={id}", labels::ENGINE_OF)],
            )])),
        };
        let volumes = self
            .docker
            .list_volumes(Some(options))
            .await
            .map_err(engine_error)?
            .volumes
            .unwrap_or_default();
        for volume in volumes {
            match self
                .docker
                .remove_volume(&volume.name, None::<RemoveVolumeOptions>)
                .await
            {
                Ok(()) => found = true,
                Err(error) if status_of(&error) == Some(404) => {}
                Err(error) => return Err(engine_error(error)),
            }
        }
        Ok(found)
    }

    /// Removes what a launch that failed left of a runner: its container,
    /// if it was made, and the engine of its own. Nothing could remove
    /// them later: a runner that was never launched is not listed.
    async fn abandon_launch(&self, id: RunnerId) {
        let name = container_name(id);
        let remove = RemoveContainerOptions {
            force: true,
            ..RemoveContainerOptions::default()
        };
        match self.docker.remove_container(&name, Some(remove)).await {
            Err(cleanup) if status_of(&cleanup) != Some(404) => {
                tracing::warn!(
                    container = name,
                    "could not remove a runner that failed to launch: {cleanup}"
                );
            }
            _ => {}
        }
        if let Err(cleanup) = self.discard_own_engine(id).await {
            tracing::warn!(
                runner = %id,
                "could not remove the engine of a runner that failed to launch: {cleanup}"
            );
        }
    }

    /// Restarts the runners their own engines have left behind.
    ///
    /// A runner given an engine of its own is in that engine's network.
    /// When the engine's container is restarted without it, by its
    /// restart policy once the engine failed, or by hand, the network the
    /// runner joined is gone: the runner runs on, cut off from its forge,
    /// and would for as long as it is left to. Docker restarts nothing
    /// for that, so every list looks for such runners, and restarts them
    /// into the network their engines now have.
    ///
    /// No list fails for it: what goes wrong is logged, and the next list
    /// looks again.
    async fn rejoin_restarted_engines(&self) {
        let Some(_rejoining) = self.rejoining.try_lock() else {
            return;
        };
        let options = ListContainersOptions {
            filters: Some(HashMap::from([
                ("label".to_owned(), vec![labels::ENGINE_OF.to_owned()]),
                ("status".to_owned(), vec!["running".to_owned()]),
            ])),
            ..ListContainersOptions::default()
        };
        let engines = match self.docker.list_containers(Some(options)).await {
            Ok(engines) => engines,
            Err(error) => {
                tracing::warn!(
                    "could not look for runners left behind by their own engines: {error}"
                );
                return;
            }
        };
        let runners: BTreeSet<RunnerId> = engines
            .iter()
            .filter_map(|engine| engine.labels.as_ref()?.get(labels::ENGINE_OF)?.parse().ok())
            .collect();
        for id in runners {
            if let Err(error) = self.rejoin_restarted_engine(id).await {
                tracing::warn!(
                    runner = %id,
                    "could not restart a runner left behind by its own engine: {error}"
                );
            }
        }
    }

    /// Restarts the runner `id` if it runs in a network its own engine,
    /// restarted since the runner was started, no longer has.
    async fn rejoin_restarted_engine(&self, id: RunnerId) -> Result<(), DockerError> {
        let (Some(runner), Some(engine)) = (
            self.running_since(&container_name(id)).await?,
            self.running_since(&own_engine::container_name(id)).await?,
        ) else {
            return Ok(());
        };
        if !own_engine::left_behind(&runner, &engine) {
            return Ok(());
        }
        tracing::warn!(
            runner = %id,
            "restarting the runner: its own engine was restarted without it, and its network with it"
        );
        let options = RestartContainerOptions {
            t: Some(self.stop_timeout),
            signal: None,
        };
        self.docker
            .restart_container(&container_name(id), Some(options))
            .await
    }

    /// When the container `name` was started, as the engine writes it, if
    /// there is such a container and it is running.
    async fn running_since(&self, name: &str) -> Result<Option<String>, DockerError> {
        match self
            .docker
            .inspect_container(name, None::<InspectContainerOptions>)
            .await
        {
            Ok(container) => Ok(container
                .state
                .filter(|state| state.status == Some(ContainerStateStatusEnum::RUNNING))
                .and_then(|state| state.started_at)),
            Err(error) if status_of(&error) == Some(404) => Ok(None),
            Err(error) => Err(error),
        }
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
        let own = own_engine_of(runner, spec)?;
        let gpu_groups = if runner.gpu_access().is_host() {
            self.gpu_groups(id, &spec.image).await?
        } else {
            BTreeSet::new()
        };
        if let Some(shares) = own
            && let Err(error) = self.create_own_engine(runner, spec, shares).await
        {
            self.abandon_launch(id).await;
            return Err(error);
        }
        let name = container_name(id);
        let options = CreateContainerOptions {
            name: Some(name.clone()),
            ..CreateContainerOptions::default()
        };
        if let Err(error) = self
            .docker
            .create_container(
                Some(options),
                container_body(runner, spec, &self.engine_socket, &self.gpus, &gpu_groups),
            )
            .await
        {
            if own.is_some() {
                self.abandon_launch(id).await;
            }
            return Err(engine_error(error));
        }

        // The engine of its own first: the runner joins the engine's
        // network, and cannot start without it.
        let started = match own {
            Some(_) => self.start_own_engine(id).await,
            None => Ok(()),
        };
        let started = match started {
            Ok(()) => self
                .docker
                .start_container(&name, None::<StartContainerOptions>)
                .await
                .map_err(engine_error),
            failed => failed,
        };
        if let Err(error) = started {
            // A runner that never started is not left behind half-made.
            self.abandon_launch(id).await;
            return Err(error);
        }

        self.inspect(&name).await?.ok_or(RuntimeError::NotFound(id))
    }

    async fn list(&self) -> Result<Vec<Runner>, RuntimeError> {
        self.rejoin_restarted_engines().await;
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
        // The engine of its own first, if it has one: the runner joins
        // the engine's network, and cannot start without it.
        self.start_own_engine(id).await?;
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
        unless_already_done(id, stopped)?;
        // The engine of its own last, if it has one: nothing is left to
        // use it, and it is not left running without its runner.
        self.stop_own_engine(id).await
    }

    async fn remove(&self, id: RunnerId) -> Result<(), RuntimeError> {
        let options = RemoveContainerOptions {
            force: true,
            v: true,
            ..RemoveContainerOptions::default()
        };
        let removed = self
            .docker
            .remove_container(&container_name(id), Some(options))
            .await
            .map_err(|error| runner_error(id, error));
        if let Err(RuntimeError::Unreachable(_) | RuntimeError::Failed(_)) = removed {
            return removed;
        }
        // The engine of its own goes with it, and the volumes the two
        // shared. They are looked for even once the runner's container is
        // gone, so that a removal that failed half-way can be asked again.
        let anything_left = self.discard_own_engine(id).await?;
        match removed {
            Err(RuntimeError::NotFound(_)) if anything_left => Ok(()),
            removed => removed,
        }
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

    /// The container's log, from both its outputs, as Docker sends it:
    /// each line with the time it was logged, the parts of a long line
    /// joined. Following, Docker ends the log when the container stops,
    /// and at once when it is not running.
    async fn stream_logs(&self, id: RunnerId, read: LogRead) -> Result<LogLines, RuntimeError> {
        let name = container_name(id);
        // Docker says there is no such container only once the log is
        // read; asked first, a runner that is not there is told from a
        // log that ends.
        self.docker
            .inspect_container(&name, None::<InspectContainerOptions>)
            .await
            .map_err(|error| runner_error(id, error))?;
        let since = read.since;
        let options = LogsOptionsBuilder::new()
            .stdout(true)
            .stderr(true)
            .timestamps(true)
            .follow(read.follow)
            .tail(
                &read
                    .tail
                    .map_or_else(|| "all".to_owned(), |tail| tail.lines().to_string()),
            )
            // Docker counts whole seconds: the lines of the second `since`
            // is in, logged before it, are left out below.
            .since(
                since
                    .and_then(|since| i32::try_from(since.unix_seconds()).ok())
                    .filter(|seconds| *seconds > 0)
                    .unwrap_or(0),
            )
            .build();
        Ok(lines_of(self.docker.logs(&name, Some(options)))
            .try_filter(move |line| {
                future::ready(match (since, line.time()) {
                    (Some(since), Some(time)) => time >= since,
                    _ => true,
                })
            })
            .map_err(move |error| runner_error(id, error))
            .boxed())
    }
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
///
/// Only if the definition asks for an engine of the runner's own is the
/// container put in that engine's network, given the volumes the spec
/// says the two share, and its user made a member of the group of the
/// engine's socket.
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
    let own = spec
        .own_engine
        .as_ref()
        .filter(|_| runner.engine_access().is_own());
    let groups: BTreeSet<u32> = socket
        .group()
        .filter(|_| engine)
        .into_iter()
        .chain(gpu_groups.iter().copied().filter(|_| gpu))
        .chain(own.map(|shares| shares.group))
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
            network_mode: own.map(|_| own_engine::runner_network(runner.id())),
            mounts: own.map(|shares| own_engine::runner_mounts(runner.id(), shares)),
            ..HostConfig::default()
        }),
        ..ContainerCreateBody::default()
    }
}

/// What the engine of `runner`'s own shares with it, as its image says,
/// if the runner is given one. A runner given one whose image does not
/// say cannot be launched.
fn own_engine_of<'a>(
    runner: &RunnerDefinition,
    spec: &'a LaunchSpec,
) -> Result<Option<&'a OwnEngine>, RuntimeError> {
    if !runner.engine_access().is_own() {
        return Ok(None);
    }
    spec.own_engine.as_ref().map(Some).ok_or_else(|| {
        RuntimeError::Failed(format!(
            "{OWN_ENGINE_FAILED}: its image, {}, does not say what the two would share",
            spec.image
        ))
    })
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

/// How a failure to give a runner an engine of its own begins, in the
/// words the panel uses for one.
const OWN_ENGINE_FAILED: &str = "could not give the runner a Docker of its own";

/// A failure of the engine while it gives a runner an engine of its own,
/// saying that this is what failed. An engine out of reach is still that.
fn own_engine_error(error: DockerError) -> RuntimeError {
    match engine_error(error) {
        RuntimeError::Failed(reason) => {
            RuntimeError::Failed(format!("{OWN_ENGINE_FAILED}: {reason}"))
        }
        other => other,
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
            own_engine: None,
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

    /// What a runner of GitHub's image shares with an engine of its own.
    fn shares() -> OwnEngine {
        OwnEngine {
            shared: vec!["/home/runner/_work".to_owned()],
            copied: vec!["/home/runner/externals".to_owned()],
            socket: "/var/run/docker.sock".to_owned(),
            group: 123,
            user: 1001,
        }
    }

    #[test]
    fn puts_a_runner_given_an_engine_of_its_own_in_its_network_with_what_they_share() {
        let definition = definition().with_engine_access(EngineAccess::Own);
        let mut spec = spec(RestartPolicy::Never);
        spec.own_engine = Some(shares());

        let host = body(&definition, &spec, &EngineSocket::default())
            .host_config
            .unwrap();

        assert_eq!(
            host.network_mode,
            Some(format!(
                "container:git-runner-swarm-{}-docker",
                definition.id()
            ))
        );
        assert_eq!(
            host.mounts,
            Some(own_engine::runner_mounts(definition.id(), &shares()))
        );
        let mounted: Vec<String> = host
            .mounts
            .unwrap()
            .into_iter()
            .filter_map(|mount| mount.target)
            .collect();
        assert_eq!(mounted, ["/var/run", "/home/runner/_work"]);
        assert_eq!(host.group_add, Some(vec!["123".to_owned()]));
        // Its own engine, and nothing of the host's.
        assert_eq!(host.binds, None);
        assert_eq!(host.privileged, None);
    }

    #[test]
    fn gives_a_runner_that_does_not_ask_for_one_nothing_of_an_engine_of_its_own() {
        let mut spec = spec(RestartPolicy::Never);
        spec.own_engine = Some(shares());

        for access in [EngineAccess::Isolated, EngineAccess::Host] {
            let definition = definition().with_engine_access(access);

            let host = body(&definition, &spec, &EngineSocket::default())
                .host_config
                .unwrap();

            assert_eq!(host.network_mode, None, "{access}");
            assert_eq!(host.mounts, None, "{access}");
            assert_eq!(host.group_add, None, "{access}");
        }
    }

    #[test]
    fn asks_an_image_what_an_engine_of_its_own_shares_only_for_a_runner_given_one() {
        let mut saying = spec(RestartPolicy::Never);
        saying.own_engine = Some(shares());
        let silent = spec(RestartPolicy::Never);
        let given = definition().with_engine_access(EngineAccess::Own);

        assert_eq!(own_engine_of(&given, &saying).unwrap(), Some(&shares()));
        assert_eq!(own_engine_of(&definition(), &saying).unwrap(), None);
        assert_eq!(own_engine_of(&definition(), &silent).unwrap(), None);
        let error = own_engine_of(&given, &silent).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the container engine failed: could not give the runner a Docker of its own: its \
             image, ghcr.io/actions/actions-runner:latest, does not say what the two would share"
        );
    }

    #[test]
    fn says_that_giving_a_runner_an_engine_of_its_own_is_what_failed() {
        let refused = DockerError::DockerResponseServerError {
            status_code: 500,
            message: "no space left on device".to_owned(),
        };
        let out_of_reach = DockerError::SocketNotFoundError("/var/run/docker.sock".to_owned());

        assert!(matches!(
            own_engine_error(refused),
            RuntimeError::Failed(message)
                if message == "could not give the runner a Docker of its own: no space left on device"
        ));
        assert!(matches!(
            own_engine_error(out_of_reach),
            RuntimeError::Unreachable(_)
        ));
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
