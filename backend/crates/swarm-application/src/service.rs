use std::fmt;
use std::sync::Arc;

use futures_util::future::join_all;
use futures_util::lock::Mutex;
use swarm_domain::{
    EngineAccess, Forge, GpuAccess, LogLine, LogTail, RegistrationToken, Runner, RunnerDefinition,
    RunnerFilter, RunnerId, RunnerLabels, RunnerLifecycle, RunnerLimits, RunnerName, RunnerScope,
    RunnerStatus,
};
use thiserror::Error;

use crate::RunnerImages;
use crate::ports::{RunnerActivity, RunnerImage, RunnerRuntime, RuntimeError};

/// How many of a runner's latest log lines are read first to tell
/// whether it runs a job: as many as are read to show a log. This is
/// read of every running runner each time runners are listed, and nearly
/// always tells.
const JOB_LOG_LINES: u32 = LogTail::DEFAULT_LINES;

/// How many times more of a runner's log is read each time what was read
/// does not tell, while the log holds more.
const JOB_LOG_GROWTH: u32 = 5;

/// What the panel does with runners: each method is one use case.
pub struct RunnerService {
    runtime: Arc<dyn RunnerRuntime>,
    images: RunnerImages,
    /// Held while a runner is created, so runners are created one at a
    /// time: see [`RunnerService::create`].
    creating: Mutex<()>,
}

/// What a runner is to be created as, and the token it registers with.
#[derive(Debug, Clone)]
pub struct CreateRunner {
    pub forge: Forge,
    pub scope: RunnerScope,
    pub name: RunnerName,
    pub labels: RunnerLabels,
    pub lifecycle: RunnerLifecycle,
    /// What it may use of its host.
    pub limits: RunnerLimits,
    /// Whether its jobs may use the engine it runs on.
    pub engine_access: EngineAccess,
    /// Whether its jobs may use its host's GPUs.
    pub gpu_access: GpuAccess,
    pub token: RegistrationToken,
    /// The key of the image to create it from; its forge's default if
    /// `None`.
    pub image: Option<String>,
}

/// Why a use case could not be carried out.
#[derive(Debug, Error)]
pub enum RunnerError {
    #[error("there is no runner {0}")]
    NotFound(RunnerId),

    #[error("a runner named {name} already serves {scope}")]
    NameTaken {
        name: RunnerName,
        scope: RunnerScope,
    },

    #[error("there is no runner image `{0}`")]
    UnknownImage(String),

    #[error("there is no runner image for {0}")]
    NoImageForForge(Forge),

    #[error("the runner image `{image}` runs runners for {serves}, not {asked}")]
    ImageForgeMismatch {
        image: String,
        serves: Forge,
        asked: Forge,
    },

    #[error(transparent)]
    Runtime(RuntimeError),
}

impl From<RuntimeError> for RunnerError {
    fn from(error: RuntimeError) -> Self {
        match error {
            RuntimeError::NotFound(id) => RunnerError::NotFound(id),
            error => RunnerError::Runtime(error),
        }
    }
}

impl fmt::Debug for RunnerService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunnerService")
            .field("images", &self.images)
            .finish_non_exhaustive()
    }
}

impl RunnerService {
    pub fn new(runtime: Arc<dyn RunnerRuntime>, images: RunnerImages) -> Self {
        Self {
            runtime,
            images,
            creating: Mutex::new(()),
        }
    }

    /// Checks the runtime runners run on answers: without it, the panel
    /// serves but can do nothing.
    ///
    /// # Errors
    ///
    /// When the runtime cannot be reached.
    pub async fn health(&self) -> Result<(), RunnerError> {
        Ok(self.runtime.ping().await?)
    }

    /// The images runners can be created from.
    pub fn images(&self) -> &RunnerImages {
        &self.images
    }

    /// Creates a runner and starts it, pulling its image first if the
    /// runtime does not have it.
    ///
    /// Runners are created one at a time: a name is found free and then
    /// taken, and of two runners asked for at once under one name in one
    /// scope, both would find it free. The second waits for the first, and
    /// is refused.
    ///
    /// # Errors
    ///
    /// When the image asked for does not exist or serves another forge,
    /// when there is no image for the forge, when another runner already
    /// goes by the name in the scope (registering would replace it on the
    /// forge), or when the runtime fails to pull the image or launch the
    /// runner.
    pub async fn create(&self, command: CreateRunner) -> Result<Runner, RunnerError> {
        let image = self.image_for(command.forge, command.image.as_deref())?;
        let definition = RunnerDefinition::new(
            RunnerId::generate(),
            command.forge,
            command.scope,
            command.name,
            command.labels,
            command.lifecycle,
        )
        .with_limits(command.limits)
        .with_engine_access(command.engine_access)
        .with_gpu_access(command.gpu_access);

        let _creating = self.creating.lock().await;
        let runners = self.runtime.list().await?;
        if runners
            .iter()
            .any(|runner| runner.definition().conflicts_with(&definition))
        {
            return Err(RunnerError::NameTaken {
                name: definition.name().clone(),
                scope: definition.scope().clone(),
            });
        }

        let spec = image.launch_spec(&definition, &command.token);
        self.runtime.ensure_image(&spec.image).await?;
        Ok(self.runtime.launch(&definition, &spec).await?)
    }

    /// The runners `filter` matches, newest first, and by name among
    /// runners created at once.
    ///
    /// A runner found being restarted after it could not register is
    /// stopped first, and listed as it then is: see
    /// [`Runner::could_not_register`].
    ///
    /// Each running runner listed says whether it runs a job, and which,
    /// as its image reads it in the latest lines the runner logged. That
    /// is one more question to the runtime per running runner the filter
    /// matches, all asked at once; a runner whose log cannot be read, or
    /// does not tell, is listed as running none, never a reason to fail
    /// the list.
    ///
    /// # Errors
    ///
    /// When the runtime cannot list its runners, or stop one that could
    /// not register.
    pub async fn list(&self, filter: &RunnerFilter) -> Result<Vec<Runner>, RunnerError> {
        let mut runners: Vec<Runner> = self
            .settled()
            .await?
            .into_iter()
            .filter(|runner| filter.matches(runner))
            .collect();
        runners.sort_by(|a, b| {
            b.created_at().cmp(&a.created_at()).then_with(|| {
                a.definition()
                    .name()
                    .as_str()
                    .cmp(b.definition().name().as_str())
            })
        });
        Ok(join_all(runners.into_iter().map(|runner| self.with_job(runner))).await)
    }

    /// The runner with this id, with the job it runs if it is running
    /// and its log tells.
    ///
    /// # Errors
    ///
    /// When there is no such runner, or the runtime cannot be asked.
    pub async fn get(&self, id: RunnerId) -> Result<Runner, RunnerError> {
        let runner = self
            .runtime
            .find(id)
            .await?
            .ok_or(RunnerError::NotFound(id))?;
        Ok(self.with_job(runner).await)
    }

    /// Starts a stopped runner, and answers it as it is once started,
    /// as [`RunnerService::get`] does.
    ///
    /// # Errors
    ///
    /// When there is no such runner, or the runtime fails to start it.
    pub async fn start(&self, id: RunnerId) -> Result<Runner, RunnerError> {
        self.runtime.start(id).await?;
        self.get(id).await
    }

    /// Stops a runner, and answers it as it is once stopped. A job it
    /// was running is cancelled. Its forge lists it as offline until it
    /// is started again.
    ///
    /// # Errors
    ///
    /// When there is no such runner, or the runtime fails to stop it.
    pub async fn stop(&self, id: RunnerId) -> Result<Runner, RunnerError> {
        self.runtime.stop(id).await?;
        self.get(id).await
    }

    /// Deletes a runner: removes its container, stopping it first if it
    /// runs.
    ///
    /// Its forge keeps listing it, offline, until it drops runners offline
    /// for long enough (GitHub: a day for an ephemeral runner, two weeks
    /// for another), as removing a registration takes a credential of the
    /// forge's the panel is not given.
    ///
    /// # Errors
    ///
    /// When there is no such runner, or the runtime fails to remove it.
    pub async fn delete(&self, id: RunnerId) -> Result<(), RunnerError> {
        self.runtime.remove(id).await?;
        Ok(())
    }

    /// The latest lines a runner logged, oldest first, as many as `tail`
    /// says at most: what the runner says as it registers and connects,
    /// and the jobs it runs.
    ///
    /// # Errors
    ///
    /// When there is no such runner, or the runtime cannot read its log.
    pub async fn logs(&self, id: RunnerId, tail: LogTail) -> Result<Vec<LogLine>, RunnerError> {
        Ok(self.runtime.logs(id, tail).await?)
    }

    /// Every runner, once none is restarted that could not register.
    ///
    /// A persistent runner is started again whenever it exits, which is
    /// what brings it back after a crash or a reboot. One that could not
    /// register would be started again for ever, to ask its forge the same
    /// thing with the same token. Nothing but the panel can tell the two
    /// apart, so the panel stops the second where it finds it: it stays
    /// as it failed, saying why, until it is started by hand or deleted.
    async fn settled(&self) -> Result<Vec<Runner>, RuntimeError> {
        let runners = self.runtime.list().await?;
        let given_up: Vec<RunnerId> = runners
            .iter()
            .filter(|runner| {
                runner.status() == RunnerStatus::Restarting && runner.could_not_register()
            })
            .map(Runner::id)
            .collect();
        if given_up.is_empty() {
            return Ok(runners);
        }
        for id in given_up {
            match self.runtime.stop(id).await {
                // Deleted since it was listed: there is nothing left to stop.
                Ok(()) | Err(RuntimeError::NotFound(_)) => {}
                Err(error) => return Err(error),
            }
        }
        self.runtime.list().await
    }

    /// The runner, with the job it runs if it is running and that can be
    /// told. Only a running runner is asked about: no other runs a job.
    async fn with_job(&self, runner: Runner) -> Runner {
        if runner.status() != RunnerStatus::Running {
            return runner;
        }
        match self.activity_of(&runner).await {
            RunnerActivity::Running(Some(job)) => runner.with_job(job),
            RunnerActivity::Running(None) => runner.with_unnamed_job(),
            RunnerActivity::Idle | RunnerActivity::FurtherBack | RunnerActivity::Untold => runner,
        }
    }

    /// What a running runner is doing, as its image reads it in the
    /// latest lines the runner logged.
    ///
    /// What tells is nearly always among the runner's last lines, so a
    /// log's latest [`JOB_LOG_LINES`] are read first. That is no
    /// promise, so when they do not tell and the log holds more, more is
    /// read, [`JOB_LOG_GROWTH`] times as much each time, up to the most
    /// a log is read at once ([`LogTail::MAX_LINES`]). A runner whose
    /// log still does not tell is answered as one that cannot be told,
    /// rather than read without end.
    ///
    /// A runner seen at work on a job it named further back is not read
    /// further for the name: such a runner writes thousands of lines a
    /// job, and its name would be found for the job's first seconds
    /// only, at the price of reading that much of every such runner on
    /// every list. That it runs a job is what is asked before it is
    /// stopped; the name would only be shown.
    ///
    /// A log that cannot be read (its runner deleted since it was listed,
    /// an engine that stopped answering) tells nothing either, and fails
    /// nothing: what asked for the runner gets the runner.
    async fn activity_of(&self, runner: &Runner) -> RunnerActivity {
        let Some(image) = self.images.for_runner(runner) else {
            return RunnerActivity::Untold;
        };
        let mut lines = JOB_LOG_LINES;
        loop {
            let Ok(tail) = LogTail::new(lines) else {
                return RunnerActivity::Untold;
            };
            let Ok(log) = self.runtime.logs(runner.id(), tail).await else {
                return RunnerActivity::Untold;
            };
            let activity = image.activity(&log);
            let read_whole = log.len() < lines as usize;
            if activity != RunnerActivity::FurtherBack || read_whole || lines >= LogTail::MAX_LINES
            {
                return activity;
            }
            lines = lines.saturating_mul(JOB_LOG_GROWTH).min(LogTail::MAX_LINES);
        }
    }

    fn image_for(&self, forge: Forge, key: Option<&str>) -> Result<&dyn RunnerImage, RunnerError> {
        let Some(key) = key else {
            return self
                .images
                .default_for(forge)
                .ok_or(RunnerError::NoImageForForge(forge));
        };
        let image = self
            .images
            .find(key)
            .ok_or_else(|| RunnerError::UnknownImage(key.to_owned()))?;
        if image.forge() != forge {
            return Err(RunnerError::ImageForgeMismatch {
                image: key.to_owned(),
                serves: image.forge(),
                asked: forge,
            });
        }
        Ok(image)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use swarm_domain::{ImageReference, JobName, OwnerName};

    use super::*;
    use crate::testing::{FakeImage, FakeRuntime};

    fn service(runtime: &Arc<FakeRuntime>) -> RunnerService {
        RunnerService::new(
            runtime.clone(),
            RunnerImages::new([
                Arc::new(FakeImage::new("github-official", Forge::GitHub)) as Arc<dyn RunnerImage>,
                Arc::new(FakeImage::new("github-custom", Forge::GitHub)),
            ]),
        )
    }

    fn command(url: &str, name: &str) -> CreateRunner {
        CreateRunner {
            forge: Forge::GitHub,
            scope: RunnerScope::parse_url(url).unwrap(),
            name: RunnerName::new(name).unwrap(),
            labels: RunnerLabels::parse_comma_separated("gpu").unwrap(),
            lifecycle: RunnerLifecycle::Persistent,
            limits: RunnerLimits::none(),
            engine_access: EngineAccess::Isolated,
            gpu_access: GpuAccess::None,
            token: RegistrationToken::new("AESOHC2S").unwrap(),
            image: None,
        }
    }

    fn existing(url: &str, name: &str) -> Runner {
        existing_at(url, name, 0)
    }

    fn existing_at(url: &str, name: &str, created_secs: u64) -> Runner {
        Runner::new(
            RunnerDefinition::new(
                RunnerId::generate(),
                Forge::GitHub,
                RunnerScope::parse_url(url).unwrap(),
                RunnerName::new(name).unwrap(),
                RunnerLabels::default(),
                RunnerLifecycle::Persistent,
            ),
            ImageReference::new("github-official:latest").unwrap(),
            RunnerStatus::Running,
            SystemTime::UNIX_EPOCH + Duration::from_secs(created_secs),
        )
    }

    /// Lines a runner writes that say nothing of a job.
    fn chatter(lines: usize) -> Vec<&'static str> {
        vec!["still connected"; lines]
    }

    fn names(runners: &[Runner]) -> Vec<&str> {
        runners
            .iter()
            .map(|runner| runner.definition().name().as_str())
            .collect()
    }

    #[tokio::test]
    async fn creates_a_runner_from_its_forges_default_image() {
        let runtime = Arc::new(FakeRuntime::default());

        let runner = service(&runtime)
            .create(command("https://github.com/otsobide/mindweaver", "builder"))
            .await
            .unwrap();

        assert_eq!(runner.definition().name().as_str(), "builder");
        assert_eq!(runner.image().as_str(), "github-official:latest");
        assert_eq!(runtime.runner(runner.id()), Some(runner));
    }

    #[tokio::test]
    async fn creates_a_runner_limited_as_it_is_asked() {
        let runtime = Arc::new(FakeRuntime::default());
        let limits = RunnerLimits::new(
            Some(swarm_domain::CpuLimit::parse("2").unwrap()),
            Some(swarm_domain::MemoryLimit::parse("4g").unwrap()),
        );

        let runner = service(&runtime)
            .create(CreateRunner {
                limits,
                ..command("https://github.com/otsobide/mindweaver", "builder")
            })
            .await
            .unwrap();

        assert_eq!(runner.definition().limits(), limits);
        assert_eq!(
            runtime.runner(runner.id()).unwrap().definition().limits(),
            limits
        );
    }

    #[tokio::test]
    async fn gives_a_runners_jobs_the_engine_only_when_asked() {
        let runtime = Arc::new(FakeRuntime::default());
        let service = service(&runtime);

        let isolated = service
            .create(command(
                "https://github.com/otsobide/mindweaver",
                "isolated",
            ))
            .await
            .unwrap();
        let given = service
            .create(CreateRunner {
                engine_access: EngineAccess::Host,
                ..command("https://github.com/otsobide/mindweaver", "given")
            })
            .await
            .unwrap();

        assert_eq!(
            isolated.definition().engine_access(),
            EngineAccess::Isolated
        );
        assert_eq!(given.definition().engine_access(), EngineAccess::Host);
    }

    #[tokio::test]
    async fn gives_a_runners_jobs_the_hosts_gpus_only_when_asked() {
        let runtime = Arc::new(FakeRuntime::default());
        let service = service(&runtime);

        let without = service
            .create(command("https://github.com/otsobide/mindweaver", "cpu"))
            .await
            .unwrap();
        let given = service
            .create(CreateRunner {
                gpu_access: GpuAccess::Host,
                ..command("https://github.com/otsobide/mindweaver", "gpu")
            })
            .await
            .unwrap();

        assert_eq!(without.definition().gpu_access(), GpuAccess::None);
        assert_eq!(given.definition().gpu_access(), GpuAccess::Host);
        assert_eq!(
            runtime
                .runner(given.id())
                .unwrap()
                .definition()
                .gpu_access(),
            GpuAccess::Host
        );
    }

    #[tokio::test]
    async fn pulls_the_image_before_launching_the_runner() {
        let runtime = Arc::new(FakeRuntime::default());

        service(&runtime)
            .create(command("https://github.com/otsobide/mindweaver", "builder"))
            .await
            .unwrap();

        let image = ImageReference::new("github-official:latest").unwrap();
        assert_eq!(runtime.launched()[0].image, image);
        assert_eq!(runtime.pulled(), [image]);
    }

    #[tokio::test]
    async fn launches_the_runner_as_its_image_says_with_its_token() {
        let runtime = Arc::new(FakeRuntime::default());

        service(&runtime)
            .create(command("https://github.com/otsobide/mindweaver", "builder"))
            .await
            .unwrap();

        let spec = &runtime.launched()[0];
        let token = spec
            .environment
            .iter()
            .find(|variable| variable.name() == "RUNNER_TOKEN")
            .unwrap();
        assert_eq!(token.value(), "AESOHC2S");
        assert!(token.is_secret());
    }

    #[tokio::test]
    async fn creates_a_runner_from_the_image_asked_for() {
        let runtime = Arc::new(FakeRuntime::default());
        let mut command = command("https://github.com/otsobide/mindweaver", "builder");
        command.image = Some("github-custom".to_owned());

        let runner = service(&runtime).create(command).await.unwrap();

        assert_eq!(runner.image().as_str(), "github-custom:latest");
    }

    #[tokio::test]
    async fn refuses_an_image_it_does_not_have() {
        let runtime = Arc::new(FakeRuntime::default());
        let mut command = command("https://github.com/otsobide/mindweaver", "builder");
        command.image = Some("gitea".to_owned());

        let error = service(&runtime).create(command).await.unwrap_err();

        assert!(matches!(error, RunnerError::UnknownImage(key) if key == "gitea"));
        assert!(runtime.launched().is_empty());
    }

    #[tokio::test]
    async fn refuses_a_forge_it_has_no_image_for() {
        let runtime = Arc::new(FakeRuntime::default());
        let service = RunnerService::new(runtime.clone(), RunnerImages::default());

        let error = service
            .create(command("https://github.com/otsobide/mindweaver", "builder"))
            .await
            .unwrap_err();

        assert!(matches!(error, RunnerError::NoImageForForge(Forge::GitHub)));
    }

    #[tokio::test]
    async fn refuses_a_name_another_runner_goes_by_in_the_scope() {
        let runtime = Arc::new(FakeRuntime::holding([existing(
            "https://github.com/otsobide/mindweaver",
            "builder",
        )]));

        let error = service(&runtime)
            .create(command("https://github.com/Otsobide/mindweaver", "Builder"))
            .await
            .unwrap_err();

        assert!(matches!(error, RunnerError::NameTaken { .. }));
        assert!(runtime.pulled().is_empty());
        assert!(runtime.launched().is_empty());
    }

    #[tokio::test]
    async fn refuses_the_second_of_two_runners_created_at_once_under_one_name() {
        let runtime = Arc::new(FakeRuntime::default());
        let service = service(&runtime);

        let (first, second) = tokio::join!(
            service.create(command("https://github.com/otsobide/mindweaver", "builder")),
            service.create(command("https://github.com/otsobide/mindweaver", "Builder")),
        );

        assert!(first.is_ok());
        assert!(matches!(second, Err(RunnerError::NameTaken { .. })));
        assert_eq!(runtime.launched().len(), 1);
    }

    #[tokio::test]
    async fn takes_a_name_another_runner_goes_by_elsewhere() {
        let runtime = Arc::new(FakeRuntime::holding([existing(
            "https://github.com/otsobide/other",
            "builder",
        )]));

        let created = service(&runtime)
            .create(command("https://github.com/otsobide/mindweaver", "builder"))
            .await;

        assert!(created.is_ok());
    }

    #[tokio::test]
    async fn launches_nothing_when_the_image_cannot_be_pulled() {
        let runtime = Arc::new(FakeRuntime::failing_pulls());

        let error = service(&runtime)
            .create(command("https://github.com/otsobide/mindweaver", "builder"))
            .await
            .unwrap_err();

        assert!(matches!(
            error,
            RunnerError::Runtime(RuntimeError::ImageUnavailable { .. })
        ));
        assert!(runtime.launched().is_empty());
    }

    #[tokio::test]
    async fn lists_the_runners_a_filter_matches() {
        let runtime = Arc::new(FakeRuntime::holding([
            existing("https://github.com/otsobide/mindweaver", "builder"),
            existing("https://github.com/someone/else", "builder"),
        ]));
        let filter = RunnerFilter::any().with_owner(OwnerName::new("otsobide").unwrap());

        let runners = service(&runtime).list(&filter).await.unwrap();

        assert_eq!(runners.len(), 1);
        assert_eq!(runners[0].definition().scope().owner().as_str(), "otsobide");
    }

    #[tokio::test]
    async fn lists_the_newest_runners_first_and_by_name_among_equals() {
        let runtime = Arc::new(FakeRuntime::holding([
            existing_at("https://github.com/otsobide/mindweaver", "oldest", 1),
            existing_at("https://github.com/otsobide/mindweaver", "newest-b", 3),
            existing_at("https://github.com/otsobide/mindweaver", "newest-a", 3),
        ]));

        let runners = service(&runtime).list(&RunnerFilter::any()).await.unwrap();

        assert_eq!(names(&runners), ["newest-a", "newest-b", "oldest"]);
    }

    /// A persistent runner as its engine reports it between two starts,
    /// having exited with `code`.
    fn restarting(name: &str, code: i64) -> Runner {
        let runner = existing("https://github.com/otsobide/mindweaver", name);
        Runner::new(
            runner.definition().clone(),
            runner.image().clone(),
            RunnerStatus::Restarting,
            runner.created_at(),
        )
        .with_exit_code(code)
    }

    #[tokio::test]
    async fn stops_a_runner_being_restarted_after_it_could_not_register() {
        let unregistered = restarting("unregistered", Runner::UNREGISTERED_EXIT_CODE);
        let runtime = Arc::new(FakeRuntime::holding([unregistered.clone()]));

        let runners = service(&runtime).list(&RunnerFilter::any()).await.unwrap();

        assert_eq!(runners.len(), 1);
        assert_eq!(runners[0].status(), RunnerStatus::Exited);
        assert!(runners[0].could_not_register());
        assert_eq!(
            runtime.runner(unregistered.id()).unwrap().status(),
            RunnerStatus::Exited
        );
    }

    #[tokio::test]
    async fn leaves_a_runner_being_restarted_after_it_failed_at_anything_else() {
        let crashed = restarting("crashed", 1);
        let runtime = Arc::new(FakeRuntime::holding([crashed.clone()]));

        let runners = service(&runtime).list(&RunnerFilter::any()).await.unwrap();

        assert_eq!(runners[0].status(), RunnerStatus::Restarting);
        assert_eq!(
            runtime.runner(crashed.id()).unwrap().status(),
            RunnerStatus::Restarting
        );
    }

    #[tokio::test]
    async fn says_whether_its_runtime_answers() {
        let answering = Arc::new(FakeRuntime::default());
        let unreachable = Arc::new(FakeRuntime::unreachable());

        assert!(service(&answering).health().await.is_ok());
        assert!(matches!(
            service(&unreachable).health().await,
            Err(RunnerError::Runtime(RuntimeError::Unreachable(_)))
        ));
    }

    #[tokio::test]
    async fn gets_a_runner_by_its_id() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));

        assert_eq!(service(&runtime).get(runner.id()).await.unwrap(), runner);
    }

    #[tokio::test]
    async fn says_when_there_is_no_runner_with_an_id() {
        let runtime = Arc::new(FakeRuntime::default());
        let id = RunnerId::generate();

        let error = service(&runtime).get(id).await.unwrap_err();

        assert!(matches!(error, RunnerError::NotFound(missing) if missing == id));
    }

    #[tokio::test]
    async fn stops_a_runner_and_answers_it_stopped() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));

        let stopped = service(&runtime).stop(runner.id()).await.unwrap();

        assert_eq!(stopped.status(), RunnerStatus::Exited);
    }

    #[tokio::test]
    async fn starts_a_stopped_runner_and_answers_it_running() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        let service = service(&runtime);
        service.stop(runner.id()).await.unwrap();

        let started = service.start(runner.id()).await.unwrap();

        assert_eq!(started.status(), RunnerStatus::Running);
    }

    #[tokio::test]
    async fn deletes_a_runner() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));

        service(&runtime).delete(runner.id()).await.unwrap();

        assert_eq!(runtime.runner(runner.id()), None);
    }

    #[tokio::test]
    async fn lists_a_running_runner_with_the_job_its_log_says_it_runs() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        runtime.logged(runner.id(), ["idle", "job: test (ubuntu-24.04, 22)"]);

        let runners = service(&runtime).list(&RunnerFilter::any()).await.unwrap();

        assert!(runners[0].is_busy());
        assert_eq!(
            runners[0].job().map(JobName::as_str),
            Some("test (ubuntu-24.04, 22)")
        );
    }

    #[tokio::test]
    async fn lists_a_runner_seen_at_work_as_busy_though_its_jobs_name_is_out_of_sight() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        runtime.logged(runner.id(), ["idle", "job: deploy"]);
        runtime.logged(runner.id(), vec!["at work"; 250]);

        let runners = service(&runtime).list(&RunnerFilter::any()).await.unwrap();

        assert!(runners[0].is_busy());
        assert_eq!(runners[0].job(), None);
        assert_eq!(runtime.log_reads(), [200]);
    }

    #[tokio::test]
    async fn lists_a_runner_done_with_its_job_without_one() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        runtime.logged(runner.id(), ["idle", "job: build", "idle"]);

        let runners = service(&runtime).list(&RunnerFilter::any()).await.unwrap();

        assert!(!runners[0].is_busy());
        assert_eq!(runners[0].job(), None);
    }

    #[tokio::test]
    async fn says_no_job_of_a_runner_that_is_not_running_and_does_not_read_its_log() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        runtime.logged(runner.id(), ["job: build"]);
        let service = service(&runtime);

        let stopped = service.stop(runner.id()).await.unwrap();
        let listed = service.list(&RunnerFilter::any()).await.unwrap();

        assert!(!stopped.is_busy());
        assert_eq!(stopped.job(), None);
        assert!(!listed[0].is_busy());
        assert_eq!(runtime.log_reads(), [] as [u32; 0]);
    }

    #[tokio::test]
    async fn gets_and_starts_a_runner_with_the_job_it_runs() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        runtime.logged(runner.id(), ["job: build"]);
        let service = service(&runtime);

        let got = service.get(runner.id()).await.unwrap();
        service.stop(runner.id()).await.unwrap();
        let started = service.start(runner.id()).await.unwrap();

        assert_eq!(got.job().map(JobName::as_str), Some("build"));
        assert_eq!(started.job().map(JobName::as_str), Some("build"));
    }

    #[tokio::test]
    async fn lists_a_runner_whose_log_cannot_be_read_without_a_job() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime =
            Arc::new(FakeRuntime::holding([runner.clone()]).with_logs_that_cannot_be_read());
        runtime.logged(runner.id(), ["job: build"]);
        let service = service(&runtime);

        let listed = service.list(&RunnerFilter::any()).await.unwrap();
        let got = service.get(runner.id()).await.unwrap();

        assert_eq!(names(&listed), ["builder"]);
        assert!(!listed[0].is_busy());
        assert!(!got.is_busy());
    }

    #[tokio::test]
    async fn reads_only_a_runners_latest_lines_when_they_say_what_it_does() {
        let busy = existing("https://github.com/otsobide/mindweaver", "busy");
        let idle = existing("https://github.com/otsobide/mindweaver", "idle");
        let runtime = Arc::new(FakeRuntime::holding([busy.clone(), idle.clone()]));
        runtime.logged(busy.id(), ["job: build"]);
        runtime.logged(idle.id(), ["idle"]);
        runtime.logged(idle.id(), chatter(1000));
        runtime.logged(idle.id(), ["idle"]);

        service(&runtime).list(&RunnerFilter::any()).await.unwrap();

        assert_eq!(runtime.log_reads(), [200, 200]);
    }

    #[tokio::test]
    async fn reads_further_back_when_a_runners_latest_lines_do_not_tell() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        runtime.logged(runner.id(), ["job: deploy"]);
        runtime.logged(runner.id(), chatter(250));

        let got = service(&runtime).get(runner.id()).await.unwrap();

        assert_eq!(got.job().map(JobName::as_str), Some("deploy"));
        assert_eq!(runtime.log_reads(), [200, 1000]);
    }

    #[tokio::test]
    async fn cannot_tell_the_job_of_a_runner_that_wrote_too_much_since_it_took_it() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        runtime.logged(runner.id(), ["job: deploy"]);
        runtime.logged(runner.id(), chatter(LogTail::MAX_LINES as usize));

        let got = service(&runtime).get(runner.id()).await.unwrap();

        assert!(!got.is_busy());
        assert_eq!(runtime.log_reads(), [200, 1000, 5000]);
    }

    #[tokio::test]
    async fn reads_no_further_into_a_log_it_has_read_whole() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        runtime.logged(runner.id(), chatter(199));

        let got = service(&runtime).get(runner.id()).await.unwrap();

        assert!(!got.is_busy());
        assert_eq!(runtime.log_reads(), [200]);
    }

    #[tokio::test]
    async fn reads_no_further_into_the_log_of_a_runner_whose_image_never_says() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        runtime.logged(runner.id(), ["job: build"]);
        runtime.logged(runner.id(), chatter(250));
        let service = RunnerService::new(
            runtime.clone(),
            RunnerImages::new([
                Arc::new(FakeImage::silent("github-official", Forge::GitHub))
                    as Arc<dyn RunnerImage>,
            ]),
        );

        let got = service.get(runner.id()).await.unwrap();

        assert!(!got.is_busy());
        assert_eq!(runtime.log_reads(), [200]);
    }

    #[tokio::test]
    async fn reads_no_log_of_a_runner_of_a_forge_it_has_no_image_for() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        runtime.logged(runner.id(), ["job: build"]);
        let service = RunnerService::new(runtime.clone(), RunnerImages::default());

        let got = service.get(runner.id()).await.unwrap();

        assert!(!got.is_busy());
        assert_eq!(runtime.log_reads(), [] as [u32; 0]);
    }

    #[tokio::test]
    async fn reads_the_logs_of_the_runners_it_lists_at_once_and_of_no_other() {
        let runtime = Arc::new(FakeRuntime::holding([
            existing("https://github.com/otsobide/mindweaver", "a"),
            existing("https://github.com/otsobide/mindweaver", "b"),
            existing("https://github.com/otsobide/mindweaver", "c"),
            existing("https://github.com/someone/else", "d"),
        ]));
        let filter = RunnerFilter::any().with_owner(OwnerName::new("otsobide").unwrap());

        service(&runtime).list(&filter).await.unwrap();

        assert_eq!(runtime.log_reads().len(), 3);
        assert_eq!(runtime.most_logs_read_at_once(), 3);
    }

    #[tokio::test]
    async fn reads_the_latest_lines_a_runner_logged() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        runtime.logged(
            runner.id(),
            [
                "√ Connected to GitHub",
                "Listening for Jobs",
                "Running job: build",
            ],
        );

        let lines = service(&runtime)
            .logs(runner.id(), LogTail::new(2).unwrap())
            .await
            .unwrap();

        let texts: Vec<&str> = lines.iter().map(LogLine::text).collect();
        assert_eq!(texts, ["Listening for Jobs", "Running job: build"]);
    }

    #[tokio::test]
    async fn says_when_there_is_no_runner_to_read_the_log_of() {
        let runtime = Arc::new(FakeRuntime::default());

        let read = service(&runtime)
            .logs(RunnerId::generate(), LogTail::default())
            .await;

        assert!(matches!(read, Err(RunnerError::NotFound(_))));
    }

    #[tokio::test]
    async fn says_when_there_is_no_runner_to_start_stop_or_delete() {
        let runtime = Arc::new(FakeRuntime::default());
        let service = service(&runtime);
        let id = RunnerId::generate();

        assert!(matches!(
            service.start(id).await,
            Err(RunnerError::NotFound(_))
        ));
        assert!(matches!(
            service.stop(id).await,
            Err(RunnerError::NotFound(_))
        ));
        assert!(matches!(
            service.delete(id).await,
            Err(RunnerError::NotFound(_))
        ));
    }
}
