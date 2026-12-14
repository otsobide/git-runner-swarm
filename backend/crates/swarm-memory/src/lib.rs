//! A runtime that keeps runners in memory, as if an engine ran them.
//!
//! For trying the panel without a container engine, and for testing what
//! drives the application (the HTTP API, for one) without one.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::SystemTime;

use async_trait::async_trait;
use futures_util::stream::{self, AbortHandle, Abortable, StreamExt};
use swarm_application::ports::{
    LaunchSpec, LogLines, LogRead, PullProgress, RunnerRuntime, RuntimeError,
};
use swarm_domain::{
    ImageReference, LogLine, LogTail, Runner, RunnerDefinition, RunnerId, RunnerStatus,
};

/// Runners kept in memory, and lost with it. A launched runner is running,
/// a stopped one has exited with 0, and every image is there to pull.
#[derive(Debug, Default)]
pub struct InMemoryRuntime {
    runners: Mutex<HashMap<RunnerId, Runner>>,
    images: Mutex<HashSet<ImageReference>>,
    /// What ends the log each reader follows of a runner, when the runner
    /// stops.
    followers: Mutex<HashMap<RunnerId, Vec<AbortHandle>>>,
}

impl InMemoryRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `image` was pulled.
    ///
    /// # Panics
    ///
    /// When another thread panicked holding the runtime's lock.
    pub fn has_image(&self, image: &ImageReference) -> bool {
        self.images.lock().unwrap().contains(image)
    }

    /// Ends the log every reader follows of a runner.
    fn stop_following(&self, id: RunnerId) {
        for follower in self
            .followers
            .lock()
            .unwrap()
            .remove(&id)
            .unwrap_or_default()
        {
            follower.abort();
        }
    }

    fn update(&self, id: RunnerId, status: RunnerStatus) -> Result<(), RuntimeError> {
        let mut runners = self.runners.lock().unwrap();
        let runner = runners.get_mut(&id).ok_or(RuntimeError::NotFound(id))?;
        if status != RunnerStatus::Running {
            self.stop_following(id);
        }
        let updated = Runner::new(
            runner.definition().clone(),
            runner.image().clone(),
            status,
            runner.created_at(),
        );
        *runner = match status {
            RunnerStatus::Exited => updated.with_exit_code(0),
            _ => updated,
        };
        Ok(())
    }
}

#[async_trait]
impl RunnerRuntime for InMemoryRuntime {
    /// Memory is always there.
    async fn ping(&self) -> Result<(), RuntimeError> {
        Ok(())
    }

    async fn ensure_image(&self, image: &ImageReference) -> Result<(), RuntimeError> {
        self.images.lock().unwrap().insert(image.clone());
        Ok(())
    }

    async fn launch(
        &self,
        runner: &RunnerDefinition,
        spec: &LaunchSpec,
    ) -> Result<Runner, RuntimeError> {
        let launched = Runner::new(
            runner.clone(),
            spec.image.clone(),
            RunnerStatus::Running,
            SystemTime::now(),
        );
        self.runners
            .lock()
            .unwrap()
            .insert(runner.id(), launched.clone());
        Ok(launched)
    }

    async fn list(&self) -> Result<Vec<Runner>, RuntimeError> {
        Ok(self.runners.lock().unwrap().values().cloned().collect())
    }

    async fn find(&self, id: RunnerId) -> Result<Option<Runner>, RuntimeError> {
        Ok(self.runners.lock().unwrap().get(&id).cloned())
    }

    async fn start(&self, id: RunnerId) -> Result<(), RuntimeError> {
        self.update(id, RunnerStatus::Running)
    }

    async fn stop(&self, id: RunnerId) -> Result<(), RuntimeError> {
        self.update(id, RunnerStatus::Exited)
    }

    async fn remove(&self, id: RunnerId) -> Result<(), RuntimeError> {
        let mut runners = self.runners.lock().unwrap();
        self.stop_following(id);
        runners
            .remove(&id)
            .map(drop)
            .ok_or(RuntimeError::NotFound(id))
    }

    /// Nothing runs, so a runner has logged nothing.
    async fn logs(&self, id: RunnerId, _tail: LogTail) -> Result<Vec<LogLine>, RuntimeError> {
        if self.runners.lock().unwrap().contains_key(&id) {
            Ok(Vec::new())
        } else {
            Err(RuntimeError::NotFound(id))
        }
    }

    /// An image is there once it was pulled.
    async fn has_image(&self, image: &ImageReference) -> Result<bool, RuntimeError> {
        Ok(self.images.lock().unwrap().contains(image))
    }

    /// There is nothing to fetch, so any image is pulled at once.
    async fn pull_image(
        &self,
        image: &ImageReference,
        progress: &(dyn Fn(PullProgress) + Send + Sync),
    ) -> Result<(), RuntimeError> {
        self.images.lock().unwrap().insert(image.clone());
        progress(PullProgress::percent(100));
        Ok(())
    }

    /// Nothing runs, so a runner's log has no line; followed while the
    /// runner runs, it ends when the runner is stopped or removed, as an
    /// engine's would.
    async fn stream_logs(&self, id: RunnerId, read: LogRead) -> Result<LogLines, RuntimeError> {
        let runners = self.runners.lock().unwrap();
        let runner = runners.get(&id).ok_or(RuntimeError::NotFound(id))?;
        if !read.follow || runner.status() != RunnerStatus::Running {
            return Ok(stream::empty().boxed());
        }
        let (follower, following) = AbortHandle::new_pair();
        self.followers
            .lock()
            .unwrap()
            .entry(id)
            .or_default()
            .push(follower);
        Ok(Abortable::new(stream::pending(), following).boxed())
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;
    use swarm_application::ports::RestartPolicy;
    use swarm_domain::{Forge, RunnerLabels, RunnerLifecycle, RunnerName, RunnerScope};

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

    fn spec() -> LaunchSpec {
        LaunchSpec {
            image: ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
            command: Vec::new(),
            environment: Vec::new(),
            restart: RestartPolicy::UnlessStopped,
            own_engine: None,
        }
    }

    #[tokio::test]
    async fn pulls_any_image() {
        let runtime = InMemoryRuntime::new();
        let image = ImageReference::new("anything:at-all").unwrap();

        runtime.ensure_image(&image).await.unwrap();

        assert!(runtime.has_image(&image));
    }

    #[tokio::test]
    async fn has_an_image_once_it_is_pulled_which_is_at_once() {
        let runtime = InMemoryRuntime::new();
        let image = ImageReference::new("anything:at-all").unwrap();
        let told = Mutex::new(Vec::new());

        let before = RunnerRuntime::has_image(&runtime, &image).await.unwrap();
        runtime
            .pull_image(&image, &|progress| told.lock().unwrap().push(progress))
            .await
            .unwrap();
        let after = RunnerRuntime::has_image(&runtime, &image).await.unwrap();

        assert!(!before);
        assert!(after);
        assert_eq!(*told.lock().unwrap(), [PullProgress::percent(100)]);
    }

    #[tokio::test]
    async fn logs_nothing_as_nothing_runs() {
        let runtime = InMemoryRuntime::new();
        let definition = definition();
        runtime.launch(&definition, &spec()).await.unwrap();

        let logged = runtime.logs(definition.id(), LogTail::default()).await;
        let unknown = runtime.logs(RunnerId::generate(), LogTail::default()).await;

        assert_eq!(logged.unwrap(), []);
        assert!(matches!(unknown, Err(RuntimeError::NotFound(_))));
    }

    #[tokio::test]
    async fn follows_the_log_of_a_running_runner_until_it_stops_or_is_removed() {
        let runtime = InMemoryRuntime::new();
        let stopped = runtime.launch(&definition(), &spec()).await.unwrap().id();
        let removed = runtime.launch(&definition(), &spec()).await.unwrap().id();
        let follow = LogRead {
            follow: true,
            ..LogRead::default()
        };
        let mut stopping = runtime.stream_logs(stopped, follow).await.unwrap();
        let mut removing = runtime.stream_logs(removed, follow).await.unwrap();

        assert!(stopping.next().now_or_never().is_none(), "it ended at once");
        assert!(removing.next().now_or_never().is_none(), "it ended at once");
        runtime.stop(stopped).await.unwrap();
        runtime.remove(removed).await.unwrap();

        assert!(stopping.next().await.is_none());
        assert!(removing.next().await.is_none());
    }

    #[tokio::test]
    async fn ends_at_once_the_log_of_a_stopped_runner_or_one_not_followed() {
        let runtime = InMemoryRuntime::new();
        let id = runtime.launch(&definition(), &spec()).await.unwrap().id();
        let follow = LogRead {
            follow: true,
            ..LogRead::default()
        };

        let whole = runtime.stream_logs(id, LogRead::default()).await.unwrap();
        runtime.stop(id).await.unwrap();
        let stopped = runtime.stream_logs(id, follow).await.unwrap();

        assert_eq!(whole.collect::<Vec<_>>().await.len(), 0);
        assert_eq!(stopped.collect::<Vec<_>>().await.len(), 0);
        assert!(matches!(
            runtime.stream_logs(RunnerId::generate(), follow).await,
            Err(RuntimeError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn holds_a_launched_runner_running() {
        let runtime = InMemoryRuntime::new();
        let definition = definition();

        let launched = runtime.launch(&definition, &spec()).await.unwrap();

        assert_eq!(launched.status(), RunnerStatus::Running);
        assert_eq!(
            runtime.find(definition.id()).await.unwrap(),
            Some(launched.clone())
        );
        assert_eq!(runtime.list().await.unwrap(), [launched]);
    }

    #[tokio::test]
    async fn stops_a_runner_as_exited_cleanly_and_starts_it_again() {
        let runtime = InMemoryRuntime::new();
        let id = runtime.launch(&definition(), &spec()).await.unwrap().id();

        runtime.stop(id).await.unwrap();
        let stopped = runtime.find(id).await.unwrap().unwrap();
        runtime.start(id).await.unwrap();
        let started = runtime.find(id).await.unwrap().unwrap();

        assert_eq!(
            (stopped.status(), stopped.exit_code()),
            (RunnerStatus::Exited, Some(0))
        );
        assert_eq!(
            (started.status(), started.exit_code()),
            (RunnerStatus::Running, None)
        );
    }

    #[tokio::test]
    async fn forgets_a_removed_runner() {
        let runtime = InMemoryRuntime::new();
        let id = runtime.launch(&definition(), &spec()).await.unwrap().id();

        runtime.remove(id).await.unwrap();

        assert_eq!(runtime.find(id).await.unwrap(), None);
        assert!(matches!(
            runtime.remove(id).await,
            Err(RuntimeError::NotFound(_))
        ));
        assert!(matches!(
            runtime.start(id).await,
            Err(RuntimeError::NotFound(_))
        ));
    }
}
