//! Fakes of the ports, for the application's own tests.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::SystemTime;

use async_trait::async_trait;
use futures_util::stream::{self, StreamExt};
use swarm_domain::{
    Forge, ForgeAddress, ImageReference, JobName, LogLine, LogStream, LogTail, LogTime,
    RegistrationToken, Runner, RunnerDefinition, RunnerId, RunnerName, RunnerScope, RunnerStatus,
};

use crate::ports::{
    EnvironmentVariable, ForgeAccount, ForgeError, ForgeRunner, LaunchSpec, LogLines, LogRead,
    PullProgress, RestartPolicy, RunnerActivity, RunnerImage, RunnerRuntime, RuntimeError,
};

/// A persistent runner of the scope at `url`, running, as a runtime would
/// hold it.
pub(crate) fn a_runner(url: &str, name: &str) -> Runner {
    Runner::new(
        RunnerDefinition::new(
            RunnerId::generate(),
            Forge::GitHub,
            RunnerScope::parse_url(url).unwrap(),
            RunnerName::new(name).unwrap(),
            swarm_domain::RunnerLabels::default(),
            swarm_domain::RunnerLifecycle::Persistent,
        ),
        ImageReference::new("github-official:latest").unwrap(),
        RunnerStatus::Running,
        SystemTime::UNIX_EPOCH,
    )
}

/// A runner image that starts `<key>:latest` and passes the runner's name
/// and token in its environment.
///
/// Its runner says what it is doing in words of its own, which no real
/// runner uses: `job: <name>` when it takes a job, `at work` while it is
/// at one, and `idle` when it waits for one.
pub(crate) struct FakeImage {
    key: String,
    forge: Forge,
    image: ImageReference,
    silent: bool,
}

impl FakeImage {
    pub(crate) fn new(key: &str, forge: Forge) -> Self {
        Self {
            key: key.to_owned(),
            forge,
            image: ImageReference::new(format!("{key}:latest")).unwrap(),
            silent: false,
        }
    }

    /// An image whose runner never says what it is doing.
    pub(crate) fn silent(key: &str, forge: Forge) -> Self {
        Self {
            silent: true,
            ..Self::new(key, forge)
        }
    }
}

impl RunnerImage for FakeImage {
    fn key(&self) -> &str {
        &self.key
    }

    fn description(&self) -> &'static str {
        "A fake runner image"
    }

    fn forge(&self) -> Forge {
        self.forge
    }

    fn image(&self) -> &ImageReference {
        &self.image
    }

    fn launch_spec(&self, runner: &RunnerDefinition, token: &RegistrationToken) -> LaunchSpec {
        LaunchSpec {
            image: self.image.clone(),
            command: vec!["run".to_owned()],
            environment: vec![
                EnvironmentVariable::plain("RUNNER_NAME", runner.name().as_str()),
                EnvironmentVariable::secret("RUNNER_TOKEN", token.expose()),
            ],
            restart: RestartPolicy::UnlessStopped,
            own_engine: None,
        }
    }

    fn activity(&self, log: &[LogLine]) -> RunnerActivity {
        if self.silent {
            return RunnerActivity::Untold;
        }
        log.iter()
            .rev()
            .find_map(|line| match line.text() {
                "idle" => Some(RunnerActivity::Idle),
                "at work" => Some(RunnerActivity::Running(None)),
                text => {
                    let job = JobName::new(text.strip_prefix("job: ")?).ok()?;
                    Some(RunnerActivity::Running(Some(job)))
                }
            })
            .unwrap_or(RunnerActivity::FurtherBack)
    }
}

/// A runtime holding runners in memory, which records the images it was
/// asked to pull and the specs it was asked to launch.
///
/// Like an engine, it does not make sure of an image at once: whatever
/// else is under way gets to run meanwhile, as it would while an engine
/// answered. Nor does it read a log at once, and it records how much of
/// each log it was asked for, and how many it was reading at a time.
/// And like an engine, it has an image once it pulled it, and makes sure
/// of one it has without pulling it again.
///
/// A pull asked for on its own can be held half-way, for a test to see
/// what there is to see while an image is being pulled.
#[derive(Default)]
pub(crate) struct FakeRuntime {
    runners: Mutex<Vec<Runner>>,
    pulled: Mutex<Vec<ImageReference>>,
    launched: Mutex<Vec<LaunchSpec>>,
    logs: Mutex<HashMap<RunnerId, Vec<LogLine>>>,
    reads: Mutex<Vec<LogRead>>,
    pulls_fail: bool,
    unreachable: bool,
    logs_fail: bool,
    log_reads: Mutex<Vec<u32>>,
    reading_logs: AtomicUsize,
    most_logs_read_at_once: AtomicUsize,
    pulls_held: AtomicBool,
}

impl FakeRuntime {
    pub(crate) fn holding(runners: impl IntoIterator<Item = Runner>) -> Self {
        Self {
            runners: Mutex::new(runners.into_iter().collect()),
            ..Self::default()
        }
    }

    /// A runtime that cannot pull any image.
    pub(crate) fn failing_pulls() -> Self {
        Self {
            pulls_fail: true,
            ..Self::default()
        }
    }

    /// A runtime that does not answer when asked whether it is there, nor
    /// for its runners.
    pub(crate) fn unreachable() -> Self {
        Self {
            unreachable: true,
            ..Self::default()
        }
    }

    /// The runtime, unable to read any runner's log.
    pub(crate) fn with_logs_that_cannot_be_read(mut self) -> Self {
        self.logs_fail = true;
        self
    }

    /// How many lines each reading of a log asked for, in the order the
    /// readings began.
    pub(crate) fn log_reads(&self) -> Vec<u32> {
        self.log_reads.lock().unwrap().clone()
    }

    /// The most logs that were being read at the same time.
    pub(crate) fn most_logs_read_at_once(&self) -> usize {
        self.most_logs_read_at_once.load(Ordering::SeqCst)
    }

    /// Holds `runner` as well, as if it had been launched.
    pub(crate) fn hold(&self, runner: Runner) {
        self.runners.lock().unwrap().push(runner);
    }

    /// Has a runner's container exit with `code`, as a runner does on its
    /// own: done with its job, or failing.
    pub(crate) fn exit(&self, id: RunnerId, code: i64) {
        let mut runners = self.runners.lock().unwrap();
        let runner = runners.iter_mut().find(|runner| runner.id() == id).unwrap();
        *runner = Runner::new(
            runner.definition().clone(),
            runner.image().clone(),
            RunnerStatus::Exited,
            runner.created_at(),
        )
        .with_exit_code(code);
    }

    /// A runtime whose pulls stop half-way, until
    /// [`FakeRuntime::release_pulls`] lets them end.
    pub(crate) fn holding_pulls() -> Self {
        Self {
            pulls_held: AtomicBool::new(true),
            ..Self::default()
        }
    }

    /// Lets the pulls held half-way go on to their end.
    pub(crate) fn release_pulls(&self) {
        self.pulls_held.store(false, Ordering::SeqCst);
    }

    pub(crate) fn pulled(&self) -> Vec<ImageReference> {
        self.pulled.lock().unwrap().clone()
    }

    pub(crate) fn launched(&self) -> Vec<LaunchSpec> {
        self.launched.lock().unwrap().clone()
    }

    /// Has a runner log `lines`, to its standard output.
    pub(crate) fn logged<'a>(&self, id: RunnerId, lines: impl IntoIterator<Item = &'a str>) {
        self.logs.lock().unwrap().entry(id).or_default().extend(
            lines
                .into_iter()
                .map(|line| LogLine::new(LogStream::Out, line)),
        );
    }

    /// Has a runner log `lines` to its standard output, each at the time
    /// given, as RFC 3339 writes it, or at none.
    pub(crate) fn logged_at<'a>(
        &self,
        id: RunnerId,
        lines: impl IntoIterator<Item = (Option<&'a str>, &'a str)>,
    ) {
        self.logs
            .lock()
            .unwrap()
            .entry(id)
            .or_default()
            .extend(lines.into_iter().map(|(time, text)| {
                let line = LogLine::new(LogStream::Out, text);
                match time {
                    Some(time) => line.with_time(LogTime::parse(time).unwrap()),
                    None => line,
                }
            }));
    }

    /// How each runner's log was asked to be read, in turn.
    pub(crate) fn reads(&self) -> Vec<LogRead> {
        self.reads.lock().unwrap().clone()
    }

    pub(crate) fn runner(&self, id: RunnerId) -> Option<Runner> {
        self.runners
            .lock()
            .unwrap()
            .iter()
            .find(|runner| runner.id() == id)
            .cloned()
    }

    /// Puts a runner in `status`. One stopped between two starts keeps
    /// the code it last exited with, as an engine's does.
    fn set_status(&self, id: RunnerId, status: RunnerStatus) -> Result<(), RuntimeError> {
        let mut runners = self.runners.lock().unwrap();
        let runner = runners
            .iter_mut()
            .find(|runner| runner.id() == id)
            .ok_or(RuntimeError::NotFound(id))?;
        let exited_with = match (runner.status(), status) {
            (RunnerStatus::Restarting, RunnerStatus::Exited) => runner.exit_code(),
            _ => None,
        };
        let updated = Runner::new(
            runner.definition().clone(),
            runner.image().clone(),
            status,
            runner.created_at(),
        );
        *runner = match exited_with {
            Some(code) => updated.with_exit_code(code),
            None => updated,
        };
        Ok(())
    }
}

#[async_trait]
impl RunnerRuntime for FakeRuntime {
    async fn ping(&self) -> Result<(), RuntimeError> {
        if self.unreachable {
            return Err(RuntimeError::Unreachable("no socket".to_owned()));
        }
        Ok(())
    }

    async fn ensure_image(&self, image: &ImageReference) -> Result<(), RuntimeError> {
        tokio::task::yield_now().await;
        if self.pulled.lock().unwrap().contains(image) {
            return Ok(());
        }
        if self.pulls_fail {
            return Err(RuntimeError::ImageUnavailable {
                image: image.clone(),
                reason: "the registry is down".to_owned(),
            });
        }
        self.pulled.lock().unwrap().push(image.clone());
        Ok(())
    }

    async fn launch(
        &self,
        runner: &RunnerDefinition,
        spec: &LaunchSpec,
    ) -> Result<Runner, RuntimeError> {
        self.launched.lock().unwrap().push(spec.clone());
        let runner = Runner::new(
            runner.clone(),
            spec.image.clone(),
            RunnerStatus::Running,
            SystemTime::now(),
        );
        self.runners.lock().unwrap().push(runner.clone());
        Ok(runner)
    }

    async fn list(&self) -> Result<Vec<Runner>, RuntimeError> {
        self.ping().await?;
        Ok(self.runners.lock().unwrap().clone())
    }

    async fn find(&self, id: RunnerId) -> Result<Option<Runner>, RuntimeError> {
        Ok(self.runner(id))
    }

    async fn start(&self, id: RunnerId) -> Result<(), RuntimeError> {
        self.set_status(id, RunnerStatus::Running)
    }

    async fn stop(&self, id: RunnerId) -> Result<(), RuntimeError> {
        self.set_status(id, RunnerStatus::Exited)
    }

    async fn remove(&self, id: RunnerId) -> Result<(), RuntimeError> {
        let mut runners = self.runners.lock().unwrap();
        let before = runners.len();
        runners.retain(|runner| runner.id() != id);
        if runners.len() == before {
            return Err(RuntimeError::NotFound(id));
        }
        Ok(())
    }

    async fn logs(&self, id: RunnerId, tail: LogTail) -> Result<Vec<LogLine>, RuntimeError> {
        self.log_reads.lock().unwrap().push(tail.lines());
        let reading = self.reading_logs.fetch_add(1, Ordering::SeqCst) + 1;
        self.most_logs_read_at_once
            .fetch_max(reading, Ordering::SeqCst);
        tokio::task::yield_now().await;
        self.reading_logs.fetch_sub(1, Ordering::SeqCst);

        if self.logs_fail {
            return Err(RuntimeError::Failed("the log is gone".to_owned()));
        }
        if self.runner(id).is_none() {
            return Err(RuntimeError::NotFound(id));
        }
        let logs = self.logs.lock().unwrap();
        let lines = logs.get(&id).map_or(&[][..], Vec::as_slice);
        let from = lines.len().saturating_sub(tail.lines() as usize);
        Ok(lines[from..].to_vec())
    }

    /// An image is there once it was pulled.
    async fn has_image(&self, image: &ImageReference) -> Result<bool, RuntimeError> {
        if self.unreachable {
            return Err(RuntimeError::Unreachable("no socket".to_owned()));
        }
        Ok(self.pulled.lock().unwrap().contains(image))
    }

    /// Pulls half of the image, waits there for as long as pulls are
    /// held, then pulls the rest, or fails to.
    async fn pull_image(
        &self,
        image: &ImageReference,
        progress: &(dyn Fn(PullProgress) + Send + Sync),
    ) -> Result<(), RuntimeError> {
        tokio::task::yield_now().await;
        progress(PullProgress::percent(50));
        while self.pulls_held.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        if self.pulls_fail {
            return Err(RuntimeError::ImageUnavailable {
                image: image.clone(),
                reason: "the registry is down".to_owned(),
            });
        }
        self.pulled.lock().unwrap().push(image.clone());
        progress(PullProgress::percent(100));
        Ok(())
    }

    /// What the runner logged, as `read` says; following, it ends with the
    /// latest line, as the log of a runner that stops then.
    async fn stream_logs(&self, id: RunnerId, read: LogRead) -> Result<LogLines, RuntimeError> {
        if self.runner(id).is_none() {
            return Err(RuntimeError::NotFound(id));
        }
        self.reads.lock().unwrap().push(read);
        let logs = self.logs.lock().unwrap();
        let lines = logs.get(&id).map_or(&[][..], Vec::as_slice);
        let from = read
            .tail
            .map_or(0, |tail| lines.len().saturating_sub(tail.lines() as usize));
        let read: Vec<Result<LogLine, RuntimeError>> = lines[from..]
            .iter()
            .filter(|line| match (read.since, line.time()) {
                (Some(since), Some(time)) => time >= since,
                _ => true,
            })
            .cloned()
            .map(Ok)
            .collect();
        Ok(stream::iter(read).boxed())
    }
}

/// An account on GitHub, at `https://github.com`, that issues the tokens
/// `FORGE-TOKEN-1`, `FORGE-TOKEN-2` and so on, and records what it was
/// asked.
pub(crate) struct FakeAccount {
    address: ForgeAddress,
    tokens_asked_for: Mutex<Vec<RunnerScope>>,
    removed: Mutex<Vec<(RunnerScope, RunnerName)>>,
    listed: Mutex<Vec<(RunnerScope, Vec<ForgeRunner>)>>,
    listings_asked_for: Mutex<Vec<RunnerScope>>,
    failing: Mutex<bool>,
}

impl Default for FakeAccount {
    fn default() -> Self {
        Self {
            address: ForgeAddress::parse("https://github.com").unwrap(),
            tokens_asked_for: Mutex::default(),
            removed: Mutex::default(),
            listed: Mutex::default(),
            listings_asked_for: Mutex::default(),
            failing: Mutex::default(),
        }
    }
}

impl FakeAccount {
    /// From now on, the forge cannot be reached.
    pub(crate) fn fail(&self) {
        *self.failing.lock().unwrap() = true;
    }

    /// From now on, the forge can be reached again.
    pub(crate) fn recover(&self) {
        *self.failing.lock().unwrap() = false;
    }

    /// From now on, the forge lists `runners` for the scope at `url`, and
    /// no others.
    pub(crate) fn lists(&self, url: &str, runners: impl IntoIterator<Item = ForgeRunner>) {
        let scope = RunnerScope::parse_url(url).unwrap();
        let mut listed = self.listed.lock().unwrap();
        listed.retain(|(listed, _)| !listed.same_as(&scope));
        listed.push((scope, runners.into_iter().collect()));
    }

    /// The scopes whose runners the forge was asked for, in order.
    pub(crate) fn listings_asked_for(&self) -> Vec<RunnerScope> {
        self.listings_asked_for.lock().unwrap().clone()
    }

    /// The scopes a registration token was asked for, in order.
    pub(crate) fn tokens_asked_for(&self) -> Vec<RunnerScope> {
        self.tokens_asked_for.lock().unwrap().clone()
    }

    /// The runners the forge was told to forget, in order.
    pub(crate) fn removed(&self) -> Vec<(RunnerScope, RunnerName)> {
        self.removed.lock().unwrap().clone()
    }

    fn reached(&self) -> Result<(), ForgeError> {
        if *self.failing.lock().unwrap() {
            return Err(ForgeError::Unreachable("no route to host".to_owned()));
        }
        Ok(())
    }
}

#[async_trait]
impl ForgeAccount for FakeAccount {
    fn forge(&self) -> Forge {
        Forge::GitHub
    }

    fn address(&self) -> &ForgeAddress {
        &self.address
    }

    async fn registration_token(
        &self,
        scope: &RunnerScope,
    ) -> Result<RegistrationToken, ForgeError> {
        // Like a forge, it does not answer at once: whatever else is
        // under way gets to run meanwhile.
        tokio::task::yield_now().await;
        self.reached()?;
        let mut asked = self.tokens_asked_for.lock().unwrap();
        asked.push(scope.clone());
        Ok(RegistrationToken::new(format!("FORGE-TOKEN-{}", asked.len())).unwrap())
    }

    async fn runners(&self, scope: &RunnerScope) -> Result<Vec<ForgeRunner>, ForgeError> {
        self.listings_asked_for.lock().unwrap().push(scope.clone());
        self.reached()?;
        Ok(self
            .listed
            .lock()
            .unwrap()
            .iter()
            .find(|(listed, _)| listed.same_as(scope))
            .map(|(_, runners)| runners.clone())
            .unwrap_or_default())
    }

    async fn remove_runner(
        &self,
        scope: &RunnerScope,
        name: &RunnerName,
    ) -> Result<(), ForgeError> {
        self.reached()?;
        self.removed
            .lock()
            .unwrap()
            .push((scope.clone(), name.clone()));
        Ok(())
    }
}
