mod forge_views;
mod reconcile;

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use futures_util::future::{join_all, try_join_all};
use futures_util::lock::Mutex;
use futures_util::stream::{BoxStream, StreamExt, TryStreamExt};
use swarm_domain::{
    EngineAccess, Forge, ForgeAddress, GpuAccess, LogCursor, LogLine, LogTail, RegistrationToken,
    Replacement, Runner, RunnerDefinition, RunnerFilter, RunnerId, RunnerLabels, RunnerLifecycle,
    RunnerLimits, RunnerName, RunnerScope, RunnerStatus,
};
use thiserror::Error;

use crate::RunnerImages;
use crate::following::{FollowedLines, followed};
use crate::forge_view::ForgeViews;
use crate::ports::{
    ForgeAccount, ForgeError, LogRead, RunnerActivity, RunnerImage, RunnerRuntime, RuntimeError,
};
use crate::pulls::{ImagePullJob, ImageState, Pulls};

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
    /// The accounts the panel has on forges: none, unless it is given
    /// one. See [`RunnerService::with_account`].
    accounts: Vec<Arc<dyn ForgeAccount>>,
    /// What the forges last said of the runners, kept for a short while.
    views: ForgeViews,
    /// Why each finished runner that could not be replaced could not, the
    /// last time it was tried, so the log says so once and not at every
    /// try.
    unreplaced: std::sync::Mutex<HashMap<RunnerId, String>>,
    /// The pulls of images it was asked for, and how each is doing: see
    /// [`RunnerService::pull_image`].
    pulls: Arc<Pulls>,
}

/// What a runner is to be created as, and the token it registers with,
/// if the panel is not to ask its forge for one.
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
    /// The token it registers with. `None` to have the panel ask the
    /// runner's forge for one, which takes an account there.
    pub token: Option<RegistrationToken>,
    /// The key of the image to create it from; its forge's default if
    /// `None`.
    pub image: Option<String>,
    /// Whether it is replaced once it has finished its job, which only a
    /// runner taking one job can be, and only with an account on its
    /// forge.
    pub replacement: Replacement,
}

/// Where the token a runner registers with comes from.
enum TokenFrom<'a> {
    /// The person creating the runner, who copied it from the forge.
    Person(RegistrationToken),
    /// The forge itself, asked through the panel's account there.
    Forge(&'a dyn ForgeAccount),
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

    #[error(
        "a registration token is needed: the panel has no account on {forge} at {address} to ask for one"
    )]
    TokenNeeded { forge: Forge, address: ForgeAddress },

    #[error(transparent)]
    Forge(#[from] ForgeError),

    #[error(
        "a runner is replaced with a token asked of its forge, and the panel has no account on {forge} at {address} to ask for one"
    )]
    ReplacementNeedsAccount { forge: Forge, address: ForgeAddress },

    #[error(
        "only a runner that takes one job can be replaced after each: one that takes job after job is never done"
    )]
    ReplacementNeedsOneJob,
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
            accounts: Vec::new(),
            views: ForgeViews::default(),
            unreplaced: std::sync::Mutex::default(),
            pulls: Arc::default(),
        }
    }

    /// The same service, with an account on a forge: what lets the panel
    /// ask that forge for registration tokens rather than a person. The
    /// first account given for a forge at an address is the one used.
    #[must_use]
    pub fn with_account(mut self, account: Arc<dyn ForgeAccount>) -> Self {
        self.accounts.push(account);
        self
    }

    /// Whether the panel has an account on `forge`, wherever it is
    /// served.
    pub fn has_account(&self, forge: Forge) -> bool {
        self.accounts.iter().any(|account| account.forge() == forge)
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
    /// runtime does not have it. A pull of the image already under way
    /// is waited for, rather than a second one started beside it.
    ///
    /// Given no token, the panel asks the runner's forge for one, with
    /// the account it has there; given one, it uses that one, and asks
    /// nothing.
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
    /// forge), when no token is given and the panel has no account on the
    /// runner's forge or the forge issues none, when the runner is to be
    /// replaced after each job but takes job after job, or the panel has
    /// no account on its forge, or when the runtime fails to pull the
    /// image or launch the runner.
    pub async fn create(&self, command: CreateRunner) -> Result<Runner, RunnerError> {
        let image = self.image_for(command.forge, command.image.as_deref())?;
        let account = self.account_for(command.forge, &command.scope);
        if command.replacement.is_after_each_job() {
            if !command.lifecycle.is_ephemeral() {
                return Err(RunnerError::ReplacementNeedsOneJob);
            }
            if account.is_none() {
                return Err(RunnerError::ReplacementNeedsAccount {
                    forge: command.forge,
                    address: command.scope.forge().clone(),
                });
            }
        }
        let token = match (command.token, account) {
            (Some(token), _) => TokenFrom::Person(token),
            (None, Some(account)) => TokenFrom::Forge(account),
            (None, None) => {
                return Err(RunnerError::TokenNeeded {
                    forge: command.forge,
                    address: command.scope.forge().clone(),
                });
            }
        };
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
        .with_gpu_access(command.gpu_access)
        .with_replacement(command.replacement);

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

        // However the pull under way ends, the image is then made sure
        // of as it ever was: there already, or pulled here.
        self.pulls.ended(image.image()).await;
        // Asked for last, once nothing else can refuse the runner: a token
        // lasts an hour, and each one asked for is a request of the few an
        // account may make.
        let token = match token {
            TokenFrom::Person(token) => token,
            TokenFrom::Forge(account) => account.registration_token(definition.scope()).await?,
        };
        let spec = image.launch_spec(&definition, &token);
        self.runtime.ensure_image(&spec.image).await?;
        let runner = self.runtime.launch(&definition, &spec).await?;
        self.changed_on_its_forge(&definition);
        Ok(runner)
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
        let runner = self.get(id).await?;
        self.changed_on_its_forge(runner.definition());
        Ok(runner)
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
        let runner = self.get(id).await?;
        self.changed_on_its_forge(runner.definition());
        Ok(runner)
    }

    /// Deletes a runner: removes its container, stopping it first if it
    /// runs.
    ///
    /// With an account on the runner's forge, the forge is then told to
    /// forget it. If it cannot be told, the runner is deleted all the
    /// same, and the panel says so in its log: deleting a runner must
    /// never wait on its forge. Without an account, the forge keeps
    /// listing the runner, offline, until it drops runners offline for
    /// long enough (GitHub: a day for an ephemeral runner, two weeks for
    /// another).
    ///
    /// # Errors
    ///
    /// When there is no such runner, or the runtime fails to remove it.
    pub async fn delete(&self, id: RunnerId) -> Result<(), RunnerError> {
        // What its forge knows it by, read before it is gone. A panel
        // with no account has no forge to tell, and nothing to read.
        let runner = if self.accounts.is_empty() {
            None
        } else {
            self.runtime.find(id).await?
        };
        self.runtime.remove(id).await?;
        if let Some(runner) = runner {
            self.forget_on_its_forge(runner.definition()).await;
            self.changed_on_its_forge(runner.definition());
        }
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

    /// Follows a runner's log: its latest lines, as many as `tail` says,
    /// then each line as it is logged, until the runner stops, each with
    /// where a reader who has it has got to.
    ///
    /// Given where a reader got to, `after`, it leaves out every line the
    /// reader has: a reader whose connection dropped, or who follows a
    /// runner started again, so picks up where it was, given no line
    /// twice, and of the lines logged meanwhile the latest `tail`.
    ///
    /// # Errors
    ///
    /// When there is no such runner, or the runtime cannot read its log;
    /// a failure once following has begun ends the stream with it.
    pub async fn follow_logs(
        &self,
        id: RunnerId,
        tail: LogTail,
        after: Option<LogCursor>,
    ) -> Result<FollowedLines, RunnerError> {
        let read = LogRead {
            tail: Some(tail),
            since: after.map(LogCursor::time),
            follow: true,
        };
        let lines = self.runtime.stream_logs(id, read).await?;
        Ok(followed(lines, after))
    }

    /// Every line a runner has logged that its runtime keeps, oldest
    /// first, as a stream, so a long log is never held whole.
    ///
    /// # Errors
    ///
    /// When there is no such runner, or the runtime cannot read its log;
    /// a failure once reading has begun ends the stream with it.
    pub async fn whole_log(
        &self,
        id: RunnerId,
    ) -> Result<BoxStream<'static, Result<LogLine, RunnerError>>, RunnerError> {
        let lines = self.runtime.stream_logs(id, LogRead::default()).await?;
        Ok(lines.map_err(RunnerError::from).boxed())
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

    /// Has a deleted runner's forge forget it, if the panel has an account
    /// there. Failing to is logged, and nothing more: the runner is gone
    /// either way.
    ///
    /// The forge knows a runner by its name in its scope. While a runner
    /// is being replaced, two of the panel's go by one name there, and
    /// what the forge lists under it is the one that is left: it is not
    /// to be forgotten for the other's sake.
    async fn forget_on_its_forge(&self, deleted: &RunnerDefinition) {
        let Some(account) = self.account_for(deleted.forge(), deleted.scope()) else {
            return;
        };
        let (name, scope) = (deleted.name(), deleted.scope());
        let namesake = match self.runtime.list().await {
            Ok(runners) => runners
                .iter()
                .any(|runner| runner.definition().conflicts_with(deleted)),
            Err(error) => {
                tracing::warn!(
                    runner = %name,
                    %scope,
                    "deleted the runner, but left it listed on its forge, unable to check no other runner goes by its name: {error}"
                );
                return;
            }
        };
        if namesake {
            return;
        }
        if let Err(error) = account.remove_runner(scope, name).await {
            tracing::warn!(
                runner = %name,
                %scope,
                "deleted the runner, but its forge still lists it: {error}"
            );
        }
    }

    /// Notes that a runner was just created, started, stopped or deleted:
    /// what its forge said of its scope's runners before is current no
    /// more, and is asked again the next time it is wanted.
    fn changed_on_its_forge(&self, changed: &RunnerDefinition) {
        if self.account_for(changed.forge(), changed.scope()).is_some() {
            self.views
                .changed(changed.forge(), changed.scope(), Instant::now());
        }
    }

    /// The account the panel has on the forge `scope` is served by, if it
    /// has one: an account on the same kind of forge at another address
    /// is not asked about runners that are none of its own.
    fn account_for(&self, forge: Forge, scope: &RunnerScope) -> Option<&dyn ForgeAccount> {
        self.accounts
            .iter()
            .map(AsRef::as_ref)
            .find(|account| account.forge() == forge && account.address() == scope.forge())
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

    /// The images runners can be created from, each with whether the
    /// runtime has it, and how the pull last asked for of it is doing.
    ///
    /// # Errors
    ///
    /// When the runtime cannot be asked which images it has.
    pub async fn image_states(&self) -> Result<Vec<ImageState>, RunnerError> {
        try_join_all(self.images.iter().map(|image| self.image_state(image))).await
    }

    /// Has the image `key` names pulled, whether or not the runtime has
    /// it: pulling an image that is there brings it up to date with its
    /// registry, for the runners created from then on.
    ///
    /// Answers the image as its pull begins, and the pull itself, for the
    /// caller to run to its end where nothing will drop it: see
    /// [`ImagePullJob`]. An image being pulled already is not pulled
    /// twice: the pull under way stands for the one asked for, and there
    /// is none to run.
    ///
    /// # Errors
    ///
    /// When there is no image by that key, or the runtime cannot be asked
    /// whether it has the image.
    pub async fn pull_image(
        &self,
        key: &str,
    ) -> Result<(ImageState, Option<ImagePullJob>), RunnerError> {
        let image = self
            .images
            .find(key)
            .ok_or_else(|| RunnerError::UnknownImage(key.to_owned()))?;
        let present = self.runtime.has_image(image.image()).await?;
        let (pull, job) = self.pulls.pull(&self.runtime, image.image());
        Ok((ImageState::new(image, present, Some(pull)), job))
    }

    /// One image, and what there is of it. Its pull is read before the
    /// runtime is asked: a pull that ends between the two then shows,
    /// for a moment, as still under way with the image there already,
    /// and never as over with the image missing, which is what a pull
    /// that came to nothing looks like.
    async fn image_state(&self, image: &dyn RunnerImage) -> Result<ImageState, RunnerError> {
        let pull = self.pulls.of(image.image());
        let present = self.runtime.has_image(image.image()).await?;
        Ok(ImageState::new(image, present, pull))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use swarm_domain::{ImageReference, JobName, LogTime, OwnerName};

    use super::*;
    use crate::ports::PullProgress;
    use crate::pulls::ImagePull;
    use crate::testing::{FakeAccount, FakeImage, FakeRuntime};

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
            token: Some(RegistrationToken::new("AESOHC2S").unwrap()),
            image: None,
            replacement: Replacement::Never,
        }
    }

    /// A service with an account on GitHub, and the account.
    fn service_with_account(runtime: &Arc<FakeRuntime>) -> (RunnerService, Arc<FakeAccount>) {
        let account = Arc::new(FakeAccount::default());
        (service(runtime).with_account(account.clone()), account)
    }

    /// The token the runtime was asked to launch its `nth` runner with.
    fn token_launched(runtime: &FakeRuntime, nth: usize) -> String {
        runtime.launched()[nth]
            .environment
            .iter()
            .find(|variable| variable.name() == "RUNNER_TOKEN")
            .unwrap()
            .value()
            .to_owned()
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
        let own = service
            .create(CreateRunner {
                engine_access: EngineAccess::Own,
                ..command("https://github.com/otsobide/mindweaver", "own")
            })
            .await
            .unwrap();

        assert_eq!(
            isolated.definition().engine_access(),
            EngineAccess::Isolated
        );
        assert_eq!(given.definition().engine_access(), EngineAccess::Host);
        assert_eq!(own.definition().engine_access(), EngineAccess::Own);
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
    async fn asks_the_runners_forge_for_a_token_when_it_is_given_none() {
        let runtime = Arc::new(FakeRuntime::default());
        let (service, account) = service_with_account(&runtime);

        let runner = service
            .create(CreateRunner {
                token: None,
                ..command("https://github.com/otsobide/mindweaver", "builder")
            })
            .await
            .unwrap();

        assert_eq!(
            account.tokens_asked_for(),
            [runner.definition().scope().clone()]
        );
        assert_eq!(token_launched(&runtime, 0), "FORGE-TOKEN-1");
    }

    #[tokio::test]
    async fn uses_the_token_it_is_given_and_asks_the_forge_for_none() {
        let runtime = Arc::new(FakeRuntime::default());
        let (service, account) = service_with_account(&runtime);

        service
            .create(command("https://github.com/otsobide/mindweaver", "builder"))
            .await
            .unwrap();

        assert!(account.tokens_asked_for().is_empty());
        assert_eq!(token_launched(&runtime, 0), "AESOHC2S");
    }

    #[tokio::test]
    async fn refuses_a_runner_without_a_token_when_it_has_no_account_on_its_forge() {
        let runtime = Arc::new(FakeRuntime::default());

        let error = service(&runtime)
            .create(CreateRunner {
                token: None,
                ..command("https://github.com/otsobide/mindweaver", "builder")
            })
            .await
            .unwrap_err();

        assert!(matches!(error, RunnerError::TokenNeeded { .. }));
        assert_eq!(
            error.to_string(),
            "a registration token is needed: the panel has no account on github at https://github.com to ask for one"
        );
        assert!(runtime.pulled().is_empty());
        assert!(runtime.launched().is_empty());
    }

    #[tokio::test]
    async fn asks_an_account_nothing_about_a_runner_of_its_forge_served_elsewhere() {
        let runtime = Arc::new(FakeRuntime::default());
        let (service, account) = service_with_account(&runtime);

        let error = service
            .create(CreateRunner {
                token: None,
                ..command("https://ghe.example.com/otsobide/mindweaver", "builder")
            })
            .await
            .unwrap_err();

        assert!(matches!(error, RunnerError::TokenNeeded { .. }));
        assert!(account.tokens_asked_for().is_empty());
    }

    #[tokio::test]
    async fn launches_nothing_when_the_forge_issues_no_token() {
        let runtime = Arc::new(FakeRuntime::default());
        let (service, account) = service_with_account(&runtime);
        account.fail();

        let error = service
            .create(CreateRunner {
                token: None,
                ..command("https://github.com/otsobide/mindweaver", "builder")
            })
            .await
            .unwrap_err();

        assert!(matches!(
            error,
            RunnerError::Forge(ForgeError::Unreachable(_))
        ));
        assert!(runtime.launched().is_empty());
    }

    #[tokio::test]
    async fn asks_the_forge_for_no_token_for_a_runner_it_refuses() {
        let runtime = Arc::new(FakeRuntime::holding([existing(
            "https://github.com/otsobide/mindweaver",
            "builder",
        )]));
        let (service, account) = service_with_account(&runtime);

        let error = service
            .create(CreateRunner {
                token: None,
                ..command("https://github.com/otsobide/mindweaver", "builder")
            })
            .await
            .unwrap_err();

        assert!(matches!(error, RunnerError::NameTaken { .. }));
        assert!(account.tokens_asked_for().is_empty());
    }

    #[tokio::test]
    async fn creates_a_runner_to_be_replaced_after_each_job_when_asked() {
        let runtime = Arc::new(FakeRuntime::default());
        let (service, _) = service_with_account(&runtime);
        let one_job = || CreateRunner {
            lifecycle: RunnerLifecycle::Ephemeral,
            ..command("https://github.com/otsobide/mindweaver", "pool-1")
        };

        let replaced = service
            .create(CreateRunner {
                replacement: Replacement::AfterEachJob,
                ..one_job()
            })
            .await
            .unwrap();
        let left = service
            .create(CreateRunner {
                name: RunnerName::new("one-shot").unwrap(),
                ..one_job()
            })
            .await
            .unwrap();

        assert_eq!(
            replaced.definition().replacement(),
            Replacement::AfterEachJob
        );
        assert_eq!(
            runtime
                .runner(replaced.id())
                .unwrap()
                .definition()
                .replacement(),
            Replacement::AfterEachJob
        );
        assert_eq!(left.definition().replacement(), Replacement::Never);
    }

    #[tokio::test]
    async fn refuses_to_replace_a_runner_that_takes_job_after_job() {
        let runtime = Arc::new(FakeRuntime::default());
        let (service, _) = service_with_account(&runtime);

        let error = service
            .create(CreateRunner {
                replacement: Replacement::AfterEachJob,
                ..command("https://github.com/otsobide/mindweaver", "builder")
            })
            .await
            .unwrap_err();

        assert!(matches!(error, RunnerError::ReplacementNeedsOneJob));
        assert!(runtime.launched().is_empty());
    }

    #[tokio::test]
    async fn refuses_to_replace_a_runner_without_an_account_on_its_forge() {
        let runtime = Arc::new(FakeRuntime::default());
        let (with_account, account) = service_with_account(&runtime);
        let asked = |url: &str| CreateRunner {
            lifecycle: RunnerLifecycle::Ephemeral,
            replacement: Replacement::AfterEachJob,
            ..command(url, "pool-1")
        };

        let none = service(&runtime)
            .create(asked("https://github.com/otsobide/mindweaver"))
            .await
            .unwrap_err();
        let elsewhere = with_account
            .create(asked("https://ghe.example.com/otsobide/mindweaver"))
            .await
            .unwrap_err();

        assert_eq!(
            none.to_string(),
            "a runner is replaced with a token asked of its forge, and the panel has no account on github at https://github.com to ask for one"
        );
        assert!(matches!(
            elsewhere,
            RunnerError::ReplacementNeedsAccount { .. }
        ));
        assert!(runtime.launched().is_empty());
        assert!(account.tokens_asked_for().is_empty());
    }

    #[tokio::test]
    async fn says_whether_it_has_an_account_on_a_forge() {
        let runtime = Arc::new(FakeRuntime::default());

        assert!(!service(&runtime).has_account(Forge::GitHub));
        assert!(service_with_account(&runtime).0.has_account(Forge::GitHub));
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
    async fn has_a_deleted_runners_forge_forget_it() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        let (service, account) = service_with_account(&runtime);

        service.delete(runner.id()).await.unwrap();

        assert_eq!(runtime.runner(runner.id()), None);
        assert_eq!(
            account.removed(),
            [(
                runner.definition().scope().clone(),
                runner.definition().name().clone()
            )]
        );
    }

    #[tokio::test]
    async fn deletes_a_runner_whose_forge_cannot_be_told() {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        let (service, account) = service_with_account(&runtime);
        account.fail();

        let deleted = service.delete(runner.id()).await;

        assert!(deleted.is_ok());
        assert_eq!(runtime.runner(runner.id()), None);
    }

    #[tokio::test]
    async fn tells_a_forge_nothing_of_a_runner_that_was_not_there_to_delete() {
        let runtime = Arc::new(FakeRuntime::default());
        let (service, account) = service_with_account(&runtime);

        let deleted = service.delete(RunnerId::generate()).await;

        assert!(matches!(deleted, Err(RunnerError::NotFound(_))));
        assert!(account.removed().is_empty());
    }

    #[tokio::test]
    async fn tells_an_account_nothing_of_a_deleted_runner_served_elsewhere() {
        let runner = existing("https://ghe.example.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        let (service, account) = service_with_account(&runtime);

        service.delete(runner.id()).await.unwrap();

        assert_eq!(runtime.runner(runner.id()), None);
        assert!(account.removed().is_empty());
    }

    #[tokio::test]
    async fn leaves_the_forge_the_runner_another_of_the_panels_goes_by_the_name_of() {
        let finished = existing("https://github.com/otsobide/mindweaver", "builder");
        let replacement = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([finished.clone(), replacement]));
        let (service, account) = service_with_account(&runtime);

        service.delete(finished.id()).await.unwrap();

        assert_eq!(runtime.runner(finished.id()), None);
        assert!(account.removed().is_empty());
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

    fn time(value: &str) -> LogTime {
        LogTime::parse(value).unwrap()
    }

    /// The text of each line followed, and where its reader got to.
    async fn followed(lines: FollowedLines) -> Vec<(String, Option<String>)> {
        lines
            .map(|line| {
                let line = line.unwrap();
                (
                    line.line.text().to_owned(),
                    line.cursor.map(|cursor| cursor.to_string()),
                )
            })
            .collect()
            .await
    }

    /// A runner that logged a line at 07:07:20, two at 07:07:21 within the
    /// same nanosecond, one Docker gave no time, and one at 07:07:22.
    fn logging() -> (Arc<FakeRuntime>, RunnerId) {
        let runner = existing("https://github.com/otsobide/mindweaver", "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        runtime.logged_at(
            runner.id(),
            [
                (Some("2026-11-10T07:07:20Z"), "Connected to GitHub"),
                (Some("2026-11-10T07:07:21Z"), "Listening for Jobs"),
                (Some("2026-11-10T07:07:21Z"), "Running job: build"),
                (None, "Error grabbing logs"),
                (Some("2026-11-10T07:07:22Z"), "Job build completed"),
            ],
        );
        (runtime, runner.id())
    }

    #[tokio::test]
    async fn follows_a_runners_log_saying_where_its_reader_got_to_with_each_line() {
        let (runtime, id) = logging();

        let lines = service(&runtime)
            .follow_logs(id, LogTail::new(4).unwrap(), None)
            .await
            .unwrap();

        assert_eq!(
            followed(lines).await,
            [
                (
                    "Listening for Jobs".to_owned(),
                    Some("2026-11-10T07:07:21.000000000Z".to_owned())
                ),
                (
                    "Running job: build".to_owned(),
                    Some("2026-11-10T07:07:21.000000000Z/2".to_owned())
                ),
                ("Error grabbing logs".to_owned(), None),
                (
                    "Job build completed".to_owned(),
                    Some("2026-11-10T07:07:22.000000000Z".to_owned())
                ),
            ]
        );
        assert_eq!(
            runtime.reads(),
            [LogRead {
                tail: Some(LogTail::new(4).unwrap()),
                since: None,
                follow: true,
            }]
        );
    }

    #[tokio::test]
    async fn picks_up_after_where_a_reader_got_to_giving_it_no_line_twice() {
        let (runtime, id) = logging();
        let service = service(&runtime);
        let at = time("2026-11-10T07:07:21Z");

        let after_one = service
            .follow_logs(id, LogTail::default(), Some(LogCursor::new(at)))
            .await
            .unwrap();
        let after_both = service
            .follow_logs(id, LogTail::default(), Some(LogCursor::new(at).next(at)))
            .await
            .unwrap();

        let texts = |lines: Vec<(String, Option<String>)>| -> Vec<String> {
            lines.into_iter().map(|(text, _)| text).collect()
        };
        let after_one = followed(after_one).await;
        assert_eq!(
            after_one[0],
            (
                "Running job: build".to_owned(),
                Some("2026-11-10T07:07:21.000000000Z/2".to_owned())
            )
        );
        assert_eq!(
            texts(after_one),
            [
                "Running job: build",
                "Error grabbing logs",
                "Job build completed"
            ]
        );
        assert_eq!(
            texts(followed(after_both).await),
            ["Error grabbing logs", "Job build completed"]
        );
        assert_eq!(runtime.reads()[0].since, Some(at));
    }

    #[tokio::test]
    async fn leaves_out_the_lines_before_where_a_reader_got_to_if_the_runtime_does_not() {
        let (runtime, id) = logging();

        let lines = service(&runtime)
            .follow_logs(
                id,
                LogTail::default(),
                Some(LogCursor::new(time("2026-11-10T07:07:21.5Z"))),
            )
            .await
            .unwrap();

        let texts: Vec<String> = followed(lines)
            .await
            .into_iter()
            .map(|(text, _)| text)
            .collect();
        assert_eq!(texts, ["Error grabbing logs", "Job build completed"]);
    }

    #[tokio::test]
    async fn reads_a_runners_whole_log() {
        let (runtime, id) = logging();

        let lines: Vec<LogLine> = service(&runtime)
            .whole_log(id)
            .await
            .unwrap()
            .try_collect()
            .await
            .unwrap();

        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0].time(), Some(time("2026-11-10T07:07:20Z")));
        assert_eq!(runtime.reads(), [LogRead::default()]);
    }

    #[tokio::test]
    async fn says_when_there_is_no_runner_to_follow_or_read_the_whole_log_of() {
        let runtime = Arc::new(FakeRuntime::default());
        let service = service(&runtime);

        assert!(matches!(
            service
                .follow_logs(RunnerId::generate(), LogTail::default(), None)
                .await,
            Err(RunnerError::NotFound(_))
        ));
        assert!(matches!(
            service.whole_log(RunnerId::generate()).await,
            Err(RunnerError::NotFound(_))
        ));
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

    fn official() -> ImageReference {
        ImageReference::new("github-official:latest").unwrap()
    }

    /// The official image, as the service says it is.
    async fn official_state(service: &RunnerService) -> ImageState {
        service
            .image_states()
            .await
            .unwrap()
            .into_iter()
            .find(|image| image.key == "github-official")
            .unwrap()
    }

    /// Lets whatever else is under way go as far as it will.
    async fn settled() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn says_which_of_its_images_the_runtime_has() {
        let runtime = Arc::new(FakeRuntime::default());
        let service = service(&runtime);

        let before = service.image_states().await.unwrap();
        service
            .create(command("https://github.com/otsobide/mindweaver", "builder"))
            .await
            .unwrap();
        let after = service.image_states().await.unwrap();

        let keys: Vec<&str> = before.iter().map(|image| image.key.as_str()).collect();
        assert_eq!(keys, ["github-official", "github-custom"]);
        assert_eq!(before[0].image, official());
        assert!(before.iter().all(|image| !image.present));
        assert!(after[0].present);
        assert!(!after[1].present);
        assert!(after.iter().all(|image| image.pull.is_none()));
    }

    #[tokio::test]
    async fn pulls_an_image_apart_from_whoever_asked_saying_how_far_along_it_is() {
        let runtime = Arc::new(FakeRuntime::holding_pulls());
        let service = service(&runtime);

        let (asked, pull) = service.pull_image("github-official").await.unwrap();
        let pulling = tokio::spawn(pull.expect("a pull to run"));
        settled().await;
        let half_way = official_state(&service).await;
        runtime.release_pulls();
        pulling.await.unwrap().unwrap();
        let pulled = official_state(&service).await;

        assert_eq!(
            (asked.present, asked.pull),
            (false, Some(ImagePull::Pulling(PullProgress::UNKNOWN)))
        );
        assert_eq!(
            (half_way.present, half_way.pull),
            (false, Some(ImagePull::Pulling(PullProgress::percent(50))))
        );
        assert_eq!((pulled.present, pulled.pull), (true, None));
    }

    #[tokio::test]
    async fn joins_a_pull_under_way_rather_than_starting_another() {
        let runtime = Arc::new(FakeRuntime::holding_pulls());
        let service = service(&runtime);
        let (_, first) = service.pull_image("github-official").await.unwrap();
        let pulling = tokio::spawn(first.expect("a pull to run"));
        settled().await;

        let (joined, second) = service.pull_image("github-official").await.unwrap();
        runtime.release_pulls();
        pulling.await.unwrap().unwrap();

        assert!(second.is_none());
        assert_eq!(
            joined.pull,
            Some(ImagePull::Pulling(PullProgress::percent(50)))
        );
        assert_eq!(runtime.pulled(), [official()]);
    }

    #[tokio::test]
    async fn pulls_again_an_image_the_runtime_has() {
        let runtime = Arc::new(FakeRuntime::default());
        let service = service(&runtime);
        let (_, first) = service.pull_image("github-official").await.unwrap();
        first.expect("a pull to run").await.unwrap();

        let (asked, again) = service.pull_image("github-official").await.unwrap();
        again.expect("a pull to run").await.unwrap();

        assert!(asked.present);
        assert_eq!(asked.pull, Some(ImagePull::Pulling(PullProgress::UNKNOWN)));
        assert_eq!(runtime.pulled(), [official(), official()]);
        assert_eq!(official_state(&service).await.pull, None);
    }

    #[tokio::test]
    async fn says_why_the_last_pull_of_an_image_failed_until_it_is_pulled_again() {
        let runtime = Arc::new(FakeRuntime::failing_pulls());
        let service = service(&runtime);

        let (_, pull) = service.pull_image("github-official").await.unwrap();
        let ended = pull.expect("a pull to run").await;
        let failed = official_state(&service).await;
        let (again, _pull) = service.pull_image("github-official").await.unwrap();

        assert!(matches!(ended, Err(RuntimeError::ImageUnavailable { .. })));
        assert!(!failed.present);
        assert_eq!(
            failed.pull,
            Some(ImagePull::Failed(
                "the image github-official:latest could not be pulled: the registry is down"
                    .to_owned()
            ))
        );
        assert_eq!(again.pull, Some(ImagePull::Pulling(PullProgress::UNKNOWN)));
    }

    #[tokio::test]
    async fn takes_a_pull_dropped_before_its_end_for_one_that_failed() {
        let runtime = Arc::new(FakeRuntime::holding_pulls());
        let service = service(&runtime);

        let (_, pull) = service.pull_image("github-official").await.unwrap();
        drop(pull);

        assert_eq!(
            official_state(&service).await.pull,
            Some(ImagePull::Failed(
                "the image github-official:latest could not be pulled: the pull was interrupted before it ended"
                    .to_owned()
            ))
        );
    }

    #[tokio::test]
    async fn refuses_to_pull_an_image_it_does_not_have() {
        let runtime = Arc::new(FakeRuntime::default());

        let refused = service(&runtime).pull_image("gitea").await;

        assert!(matches!(refused, Err(RunnerError::UnknownImage(key)) if key == "gitea"));
        assert!(runtime.pulled().is_empty());
    }

    #[tokio::test]
    async fn cannot_say_which_images_a_runtime_out_of_reach_has() {
        let runtime = Arc::new(FakeRuntime::unreachable());
        let service = service(&runtime);

        assert!(matches!(
            service.image_states().await,
            Err(RunnerError::Runtime(RuntimeError::Unreachable(_)))
        ));
        assert!(matches!(
            service.pull_image("github-official").await,
            Err(RunnerError::Runtime(RuntimeError::Unreachable(_)))
        ));
    }

    #[tokio::test]
    async fn waits_for_a_pull_of_its_image_under_way_before_creating_a_runner() {
        let runtime = Arc::new(FakeRuntime::holding_pulls());
        let service = service(&runtime);
        let (_, pull) = service.pull_image("github-official").await.unwrap();
        let pulling = tokio::spawn(pull.expect("a pull to run"));

        let (created, ()) = tokio::join!(
            service.create(command("https://github.com/otsobide/mindweaver", "builder")),
            async {
                settled().await;
                assert!(
                    runtime.launched().is_empty(),
                    "created before its image was pulled"
                );
                runtime.release_pulls();
            },
        );
        pulling.await.unwrap().unwrap();

        assert!(created.is_ok());
        assert_eq!(runtime.launched().len(), 1);
        // The pull under way was the only one: none was started beside it.
        assert_eq!(runtime.pulled(), [official()]);
    }

    #[tokio::test]
    async fn creates_a_runner_once_the_pull_it_waited_for_came_to_nothing() {
        let runtime = Arc::new(FakeRuntime::holding_pulls());
        let service = service(&runtime);
        let (_, pull) = service.pull_image("github-official").await.unwrap();

        let (created, ()) = tokio::join!(
            service.create(command("https://github.com/otsobide/mindweaver", "builder")),
            async {
                settled().await;
                runtime.release_pulls();
                drop(pull);
            },
        );

        // The image is pulled as it would have been with no pull to wait for.
        assert!(created.is_ok());
        assert_eq!(runtime.pulled(), [official()]);
    }
}
