//! The use case that sets right what runners do on their own, with no
//! one looking at the panel.

use std::collections::HashMap;
use std::sync::{MutexGuard, PoisonError};

use swarm_domain::{Runner, RunnerId};

use super::{RunnerError, RunnerService};
use crate::ports::{RunnerImage, RuntimeError};

impl RunnerService {
    /// Sets right what runners have done on their own since it was last
    /// called, which nothing but the panel can. Meant to be called every
    /// few seconds, for as long as the panel runs:
    ///
    /// - a runner being restarted after it could not register is stopped,
    ///   as [`RunnerService::list`] stops those it finds: see
    ///   [`Runner::could_not_register`];
    /// - a runner to be replaced after each job, once it has finished its
    ///   job, is replaced: another is created of the same definition,
    ///   under a new id and with a token asked of its forge, and the
    ///   finished one is removed. So one runner asked to be replaced is
    ///   one runner always there to take a job, and each job runs where
    ///   none has run.
    ///
    /// A runner is replaced only when its container exited with 0: one
    /// that failed, or could not register, is left as it is, for another
    /// in its place would likely do the same, over and over. A runner
    /// that cannot be replaced (its forge out of reach, its token
    /// refused) is left as it finished, tried again at the next call,
    /// and the panel says why in its log, once.
    ///
    /// # Errors
    ///
    /// When the runtime cannot list its runners, or stop one that could
    /// not register.
    pub async fn reconcile(&self) -> Result<(), RunnerError> {
        let runners = self.settled().await?;
        self.views.forget_all_but(&runners);
        self.unreplaced()
            .retain(|id, _| runners.iter().any(|runner| runner.id() == *id));

        for finished in runners.iter().filter(|runner| {
            runner.definition().replacement().is_after_each_job() && runner.finished_its_job()
        }) {
            let replaced = self.replace(finished.id()).await;
            let mut unreplaced = self.unreplaced();
            match replaced {
                Ok(()) => {
                    unreplaced.remove(&finished.id());
                }
                Err(error) => {
                    let reason = error.to_string();
                    if unreplaced.get(&finished.id()) != Some(&reason) {
                        tracing::warn!(
                            runner = %finished.definition().name(),
                            scope = %finished.definition().scope(),
                            "the runner finished its job and is not replaced yet: {reason}"
                        );
                        unreplaced.insert(finished.id(), reason);
                    }
                }
            }
        }
        Ok(())
    }

    /// Replaces the runner `id`, if it is still there and done with its
    /// job: launches another of its definition, then removes it.
    ///
    /// Runners are created one at a time, replacements too: see
    /// [`RunnerService::create`]. The replacement goes by the finished
    /// runner's name, in its scope, which is the one case two of the
    /// panel's runners do. So if a newer runner goes by its name already
    /// (the panel replaced it, and failed to remove it, or stopped before
    /// it did), the finished one is only removed.
    ///
    /// The forge is asked for the token before runners are kept from
    /// being created, not while: this is done every few seconds, and a
    /// forge slow to answer would otherwise keep a person waiting to
    /// create a runner of their own. So what was found is looked at
    /// again once the token is there.
    async fn replace(&self, id: RunnerId) -> Result<(), RunnerError> {
        let runners = self.runtime.list().await?;
        let launch = match Finished::among(&runners, id) {
            None => return Ok(()),
            Some(Finished::Replaced) => None,
            Some(Finished::Standing(finished)) => {
                let definition = finished.definition();
                let account = self
                    .account_for(definition.forge(), definition.scope())
                    .ok_or_else(|| RunnerError::ReplacementNeedsAccount {
                        forge: definition.forge(),
                        address: definition.scope().forge().clone(),
                    })?;
                let image = self.image_of(finished)?;
                let replacement = definition.clone().with_id(RunnerId::generate());
                let token = account.registration_token(replacement.scope()).await?;
                let spec = image.launch_spec(&replacement, &token);
                Some((replacement, spec))
            }
        };

        // An image being pulled as asked is waited for, as `create` waits
        // for it, rather than pulled a second time beside it; and before
        // the lock is taken, so creations are not held up meanwhile.
        if let Some((_, spec)) = &launch {
            self.pulls.ended(&spec.image).await;
        }

        let _creating = self.creating.lock().await;
        let runners = self.runtime.list().await?;
        let definition = match (Finished::among(&runners, id), launch) {
            // Deleted or started again while its forge was asked. Or what
            // had taken its place is gone again: it is left for the next
            // time, when a token is asked for it.
            (None, _) | (Some(Finished::Standing(_)), None) => return Ok(()),
            (Some(Finished::Replaced), _) => runners
                .iter()
                .find(|runner| runner.id() == id)
                .map(|finished| finished.definition().clone()),
            (Some(Finished::Standing(finished)), Some((replacement, spec))) => {
                self.runtime.ensure_image(&spec.image).await?;
                let launched = self.runtime.launch(&replacement, &spec).await?;
                tracing::info!(
                    runner = %replacement.name(),
                    scope = %replacement.scope(),
                    finished = %id,
                    replacement = %launched.id(),
                    "replaced a runner that finished its job"
                );
                Some(finished.definition().clone())
            }
        };
        match self.runtime.remove(id).await {
            // Deleted meanwhile: there is nothing left to remove.
            Ok(()) | Err(RuntimeError::NotFound(_)) => {}
            Err(error) => return Err(error.into()),
        }
        if let Some(definition) = definition {
            self.changed_on_its_forge(&definition);
        }
        Ok(())
    }

    /// Why each finished runner could not be replaced, the last time it
    /// was tried. What it holds is whole whatever panicked holding it.
    fn unreplaced(&self) -> MutexGuard<'_, HashMap<RunnerId, String>> {
        self.unreplaced
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The image a runner is replaced from: the one of the panel's that
    /// runs what the runner ran, so a runner created from an image asked
    /// for by key is replaced from the same; or, when the panel runs that
    /// no more (it was given another tag since), its forge's default.
    fn image_of(&self, runner: &Runner) -> Result<&dyn RunnerImage, RunnerError> {
        let forge = runner.definition().forge();
        self.images
            .iter()
            .find(|image| image.forge() == forge && image.image() == runner.image())
            .or_else(|| self.images.default_for(forge))
            .ok_or(RunnerError::NoImageForForge(forge))
    }
}

/// A runner done with its job, as it stands among the panel's runners.
enum Finished<'a> {
    /// Nothing has taken its place: it is to be replaced.
    Standing(&'a Runner),
    /// A newer runner goes by its name in its scope already: it is only
    /// to be removed.
    Replaced,
}

impl<'a> Finished<'a> {
    /// The runner `id` among `runners`, if it is there and done with its
    /// job: not deleted, and not started again.
    fn among(runners: &'a [Runner], id: RunnerId) -> Option<Self> {
        let finished = runners
            .iter()
            .find(|runner| runner.id() == id)
            .filter(|runner| runner.finished_its_job())?;
        let replaced = runners.iter().any(|other| {
            other.definition().conflicts_with(finished.definition())
                && (other.created_at(), other.id()) > (finished.created_at(), finished.id())
        });
        Some(if replaced {
            Finished::Replaced
        } else {
            Finished::Standing(finished)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use swarm_domain::{
        CpuLimit, Forge, GpuAccess, ImageReference, Replacement, RunnerDefinition, RunnerLabels,
        RunnerLifecycle, RunnerLimits, RunnerName, RunnerScope, RunnerStatus,
    };

    use super::*;
    use crate::RunnerImages;
    use crate::ports::{ForgeError, RunnerRuntime};
    use crate::testing::{FakeAccount, FakeImage, FakeRuntime, a_runner};

    const REPOSITORY: &str = "https://github.com/otsobide/mindweaver";

    fn service(runtime: &Arc<FakeRuntime>) -> RunnerService {
        RunnerService::new(
            runtime.clone(),
            RunnerImages::new([
                Arc::new(FakeImage::new("github-official", Forge::GitHub)) as Arc<dyn RunnerImage>,
                Arc::new(FakeImage::new("github-custom", Forge::GitHub)),
            ]),
        )
    }

    fn service_with_account(runtime: &Arc<FakeRuntime>) -> (RunnerService, Arc<FakeAccount>) {
        let account = Arc::new(FakeAccount::default());
        (service(runtime).with_account(account.clone()), account)
    }

    /// A runner taking one job, to be replaced after it, that exited with
    /// `code`, created `created_secs` after the epoch.
    fn exited_at(name: &str, code: i64, created_secs: u64) -> Runner {
        Runner::new(
            RunnerDefinition::new(
                RunnerId::generate(),
                Forge::GitHub,
                RunnerScope::parse_url(REPOSITORY).unwrap(),
                RunnerName::new(name).unwrap(),
                RunnerLabels::parse_comma_separated("gpu,large").unwrap(),
                RunnerLifecycle::Ephemeral,
            )
            .with_limits(RunnerLimits::new(Some(CpuLimit::parse("2").unwrap()), None))
            .with_gpu_access(GpuAccess::Host)
            .with_replacement(Replacement::AfterEachJob),
            ImageReference::new("github-official:latest").unwrap(),
            RunnerStatus::Exited,
            SystemTime::UNIX_EPOCH + Duration::from_secs(created_secs),
        )
        .with_exit_code(code)
    }

    /// One that has finished its job.
    fn finished(name: &str) -> Runner {
        exited_at(name, 0, 0)
    }

    /// The same runner, as it was before it exited.
    fn running(runner: &Runner) -> Runner {
        Runner::new(
            runner.definition().clone(),
            runner.image().clone(),
            RunnerStatus::Running,
            runner.created_at(),
        )
    }

    async fn held(runtime: &FakeRuntime) -> Vec<Runner> {
        runtime.list().await.unwrap()
    }

    #[tokio::test]
    async fn replaces_a_runner_that_finished_its_job_with_another_of_its_definition() {
        let finished = finished("pool-1");
        let runtime = Arc::new(FakeRuntime::holding([finished.clone()]));
        let (service, account) = service_with_account(&runtime);

        service.reconcile().await.unwrap();

        let runners = held(&runtime).await;
        assert_eq!(runners.len(), 1);
        let replacement = &runners[0];
        assert_ne!(replacement.id(), finished.id());
        assert_eq!(
            replacement.definition(),
            &finished.definition().clone().with_id(replacement.id())
        );
        assert_eq!(replacement.status(), RunnerStatus::Running);
        assert_eq!(runtime.runner(finished.id()), None);
        assert_eq!(runtime.pulled(), [finished.image().clone()]);
        assert_eq!(
            account.tokens_asked_for(),
            [finished.definition().scope().clone()]
        );
        let token = runtime.launched()[0]
            .environment
            .iter()
            .find(|variable| variable.name() == "RUNNER_TOKEN")
            .unwrap()
            .value()
            .to_owned();
        assert_eq!(token, "FORGE-TOKEN-1");
    }

    #[tokio::test]
    async fn replaces_a_runner_again_after_each_job() {
        let runtime = Arc::new(FakeRuntime::holding([finished("pool-1")]));
        let (service, account) = service_with_account(&runtime);

        service.reconcile().await.unwrap();
        let first = held(&runtime).await[0].clone();
        service.reconcile().await.unwrap();
        assert_eq!(held(&runtime).await, std::slice::from_ref(&first));

        runtime.exit(first.id(), 0);
        service.reconcile().await.unwrap();

        let runners = held(&runtime).await;
        assert_eq!(runners.len(), 1);
        assert_ne!(runners[0].id(), first.id());
        assert_eq!(account.tokens_asked_for().len(), 2);
    }

    #[tokio::test]
    async fn leaves_a_runner_that_finished_its_job_and_is_not_to_be_replaced() {
        let done = finished("one-shot");
        let done = Runner::new(
            done.definition()
                .clone()
                .with_replacement(Replacement::Never),
            done.image().clone(),
            RunnerStatus::Exited,
            done.created_at(),
        )
        .with_exit_code(0);
        let runtime = Arc::new(FakeRuntime::holding([done.clone()]));
        let (service, account) = service_with_account(&runtime);

        service.reconcile().await.unwrap();

        assert_eq!(held(&runtime).await, [done]);
        assert!(account.tokens_asked_for().is_empty());
    }

    #[tokio::test]
    async fn replaces_no_runner_that_failed_could_not_register_or_still_runs() {
        let failed = exited_at("failed", 1, 0);
        let unregistered = exited_at("unregistered", Runner::UNREGISTERED_EXIT_CODE, 0);
        let waiting = running(&finished("waiting"));
        let before = [failed, unregistered, waiting];
        let runtime = Arc::new(FakeRuntime::holding(before.clone()));
        let (service, account) = service_with_account(&runtime);

        service.reconcile().await.unwrap();

        assert_eq!(held(&runtime).await, before);
        assert!(account.tokens_asked_for().is_empty());
        assert!(runtime.launched().is_empty());
    }

    #[tokio::test]
    async fn keeps_a_finished_runner_until_its_forge_issues_the_token_to_replace_it_with() {
        let finished = finished("pool-1");
        let runtime = Arc::new(FakeRuntime::holding([finished.clone()]));
        let (service, account) = service_with_account(&runtime);
        account.fail();

        let reconciled = service.reconcile().await;

        assert!(reconciled.is_ok());
        assert_eq!(held(&runtime).await, std::slice::from_ref(&finished));

        account.recover();
        service.reconcile().await.unwrap();

        let runners = held(&runtime).await;
        assert_eq!(runners.len(), 1);
        assert_ne!(runners[0].id(), finished.id());
    }

    #[tokio::test]
    async fn keeps_a_finished_runner_it_has_no_account_to_replace_with() {
        let finished = finished("pool-1");
        let runtime = Arc::new(FakeRuntime::holding([finished.clone()]));
        let service = service(&runtime);

        let reconciled = service.reconcile().await;
        let replaced = service.replace(finished.id()).await;

        assert!(reconciled.is_ok());
        assert!(matches!(
            replaced,
            Err(RunnerError::ReplacementNeedsAccount { .. })
        ));
        assert_eq!(held(&runtime).await, [finished]);
    }

    #[tokio::test]
    async fn keeps_a_finished_runner_whose_image_cannot_be_pulled() {
        let finished = finished("pool-1");
        let runtime = Arc::new(FakeRuntime::failing_pulls());
        runtime.hold(finished.clone());
        let (service, _) = service_with_account(&runtime);

        service.reconcile().await.unwrap();

        assert_eq!(held(&runtime).await, [finished]);
        assert!(runtime.launched().is_empty());
    }

    #[tokio::test]
    async fn replaces_no_runner_deleted_while_its_forge_was_asked_for_a_token() {
        let finished = finished("pool-1");
        let runtime = Arc::new(FakeRuntime::holding([finished.clone()]));
        let (service, account) = service_with_account(&runtime);

        let (reconciled, deleted) =
            tokio::join!(service.reconcile(), service.delete(finished.id()));

        assert!(reconciled.is_ok());
        assert!(deleted.is_ok());
        assert_eq!(account.tokens_asked_for().len(), 1);
        assert!(runtime.launched().is_empty());
        assert!(held(&runtime).await.is_empty());
    }

    #[tokio::test]
    async fn keeps_no_one_from_creating_a_runner_while_its_forge_is_asked_for_a_token() {
        let runtime = Arc::new(FakeRuntime::holding([finished("pool-1")]));
        let (service, _) = service_with_account(&runtime);
        let another = crate::CreateRunner {
            forge: Forge::GitHub,
            scope: RunnerScope::parse_url(REPOSITORY).unwrap(),
            name: RunnerName::new("builder").unwrap(),
            labels: RunnerLabels::default(),
            lifecycle: RunnerLifecycle::Persistent,
            limits: RunnerLimits::none(),
            engine_access: swarm_domain::EngineAccess::Isolated,
            gpu_access: GpuAccess::None,
            token: Some(swarm_domain::RegistrationToken::new("AESOHC2S").unwrap()),
            image: None,
            replacement: Replacement::Never,
        };

        let (reconciled, created) = tokio::join!(service.reconcile(), service.create(another));

        assert!(reconciled.is_ok());
        assert!(created.is_ok());
        // The one a person asked for was launched first, not made to wait
        // for the forge to answer about the other.
        let launched: Vec<String> = runtime
            .launched()
            .iter()
            .map(|spec| {
                spec.environment
                    .iter()
                    .find(|variable| variable.name() == "RUNNER_NAME")
                    .unwrap()
                    .value()
                    .to_owned()
            })
            .collect();
        assert_eq!(launched, ["builder", "pool-1"]);
    }

    #[tokio::test]
    async fn only_removes_a_finished_runner_a_newer_one_took_the_place_of() {
        let finished = exited_at("pool-1", 0, 10);
        let replacement = running(&exited_at("pool-1", 0, 20));
        let runtime = Arc::new(FakeRuntime::holding([
            finished.clone(),
            replacement.clone(),
        ]));
        let (service, account) = service_with_account(&runtime);

        service.reconcile().await.unwrap();

        assert_eq!(held(&runtime).await, [replacement]);
        assert!(runtime.launched().is_empty());
        assert!(account.tokens_asked_for().is_empty());
    }

    #[tokio::test]
    async fn replaces_the_newest_of_finished_runners_of_one_name_and_removes_the_rest() {
        let older = exited_at("pool-1", 0, 10);
        let newer = exited_at("pool-1", 0, 20);
        let runtime = Arc::new(FakeRuntime::holding([newer.clone(), older.clone()]));
        let (service, account) = service_with_account(&runtime);

        service.reconcile().await.unwrap();

        let runners = held(&runtime).await;
        assert_eq!(runners.len(), 1);
        assert!(runners[0].id() != older.id() && runners[0].id() != newer.id());
        assert_eq!(runners[0].status(), RunnerStatus::Running);
        assert_eq!(account.tokens_asked_for().len(), 1);
    }

    #[tokio::test]
    async fn replaces_a_runner_from_the_image_it_ran_or_its_forges_default_if_that_is_gone() {
        let from = |image: &str| {
            let runner = finished(&format!("from-{}", image.replace([':', '.'], "-")));
            Runner::new(
                runner.definition().clone(),
                ImageReference::new(image).unwrap(),
                RunnerStatus::Exited,
                runner.created_at(),
            )
            .with_exit_code(0)
        };
        let runtime = Arc::new(FakeRuntime::holding([
            from("github-custom:latest"),
            from("github-official:1.0"),
        ]));
        let (service, _) = service_with_account(&runtime);

        service.reconcile().await.unwrap();

        let mut images: Vec<String> = held(&runtime)
            .await
            .iter()
            .map(|runner| runner.image().to_string())
            .collect();
        images.sort_unstable();
        assert_eq!(images, ["github-custom:latest", "github-official:latest"]);
    }

    #[tokio::test]
    async fn stops_a_runner_being_restarted_after_it_could_not_register() {
        let runner = a_runner(REPOSITORY, "unregistered");
        let restarting = Runner::new(
            runner.definition().clone(),
            runner.image().clone(),
            RunnerStatus::Restarting,
            runner.created_at(),
        )
        .with_exit_code(Runner::UNREGISTERED_EXIT_CODE);
        let runtime = Arc::new(FakeRuntime::holding([restarting]));

        service(&runtime).reconcile().await.unwrap();

        let stopped = runtime.runner(runner.id()).unwrap();
        assert_eq!(stopped.status(), RunnerStatus::Exited);
        assert!(stopped.could_not_register());
    }

    #[tokio::test]
    async fn fails_when_its_runtime_cannot_be_asked_for_its_runners() {
        let runtime = Arc::new(FakeRuntime::unreachable());

        let reconciled = service(&runtime).reconcile().await;

        assert!(matches!(
            reconciled,
            Err(RunnerError::Runtime(RuntimeError::Unreachable(_)))
        ));
    }

    #[tokio::test]
    async fn says_why_a_runner_is_not_replaced_as_its_forge_says_it() {
        let finished = finished("pool-1");
        let runtime = Arc::new(FakeRuntime::holding([finished.clone()]));
        let (service, account) = service_with_account(&runtime);
        account.fail();

        let replaced = service.replace(finished.id()).await;

        assert!(matches!(
            replaced,
            Err(RunnerError::Forge(ForgeError::Unreachable(_)))
        ));
    }
}
