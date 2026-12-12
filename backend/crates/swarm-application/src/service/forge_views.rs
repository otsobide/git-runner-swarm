//! The use cases about what a runner's forge says of it.

use std::collections::HashMap;
use std::time::Instant;

use swarm_domain::{Runner, RunnerId};

use super::RunnerService;
use crate::ForgeView;

impl RunnerService {
    /// What its forge says of each of `runners`, by the runner's id:
    /// whether it is registered there, connected, and running a job.
    ///
    /// A runner is left out when the panel has no account on its forge,
    /// and when its forge could not be asked: the forge failing fails
    /// nothing, the panel says so in its log, once, and the runner is
    /// simply known by what its container does.
    ///
    /// The forge is asked once for each scope, not for each runner, and
    /// what it says is taken for current for a short while, so listing
    /// the runners every few seconds does not ask it as often.
    pub async fn forge_views(&self, runners: &[Runner]) -> HashMap<RunnerId, ForgeView> {
        self.views
            .of(
                runners,
                |runner| {
                    let definition = runner.definition();
                    self.account_for(definition.forge(), definition.scope())
                },
                Instant::now(),
            )
            .await
    }

    /// What its forge says of `runner`, as [`RunnerService::forge_views`]
    /// says it of many.
    pub async fn forge_view(&self, runner: &Runner) -> Option<ForgeView> {
        self.forge_views(std::slice::from_ref(runner))
            .await
            .remove(&runner.id())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use swarm_domain::{Forge, RunnerFilter};

    use super::*;
    use crate::ports::{ForgeRunner, RunnerImage};
    use crate::testing::{FakeAccount, FakeImage, FakeRuntime, a_runner};
    use crate::{ForgeStatus, RunnerImages};

    const REPOSITORY: &str = "https://github.com/otsobide/mindweaver";

    fn service(runtime: &Arc<FakeRuntime>) -> RunnerService {
        RunnerService::new(
            runtime.clone(),
            RunnerImages::new([
                Arc::new(FakeImage::new("github-official", Forge::GitHub)) as Arc<dyn RunnerImage>
            ]),
        )
    }

    #[tokio::test]
    async fn says_what_each_runners_forge_says_of_it() {
        let runners = [
            a_runner(REPOSITORY, "builder"),
            a_runner(REPOSITORY, "tester"),
        ];
        let runtime = Arc::new(FakeRuntime::holding(runners.clone()));
        let account = Arc::new(FakeAccount::default());
        account.lists(
            REPOSITORY,
            [ForgeRunner {
                name: "builder".to_owned(),
                online: true,
                busy: true,
            }],
        );
        let service = service(&runtime).with_account(account.clone());

        let listed = service.list(&RunnerFilter::any()).await.unwrap();
        let views = service.forge_views(&listed).await;
        let one = service.forge_view(&runners[1]).await;

        assert_eq!(
            views[&runners[0].id()],
            ForgeView {
                status: ForgeStatus::Online,
                busy: true
            }
        );
        assert_eq!(views[&runners[1].id()].status, ForgeStatus::Unregistered);
        assert_eq!(one, Some(views[&runners[1].id()]));
        assert_eq!(account.listings_asked_for().len(), 1);
    }

    #[tokio::test]
    async fn says_nothing_of_what_a_forge_says_without_an_account_on_it() {
        let runner = a_runner(REPOSITORY, "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        let service = service(&runtime);

        assert!(
            service
                .forge_views(std::slice::from_ref(&runner))
                .await
                .is_empty()
        );
        assert_eq!(service.forge_view(&runner).await, None);
    }

    #[tokio::test]
    async fn lists_its_runners_whether_or_not_their_forge_can_be_asked() {
        let runner = a_runner(REPOSITORY, "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        let account = Arc::new(FakeAccount::default());
        account.fail();
        let service = service(&runtime).with_account(account);

        let listed = service.list(&RunnerFilter::any()).await.unwrap();

        assert_eq!(listed, [runner]);
        assert!(service.forge_views(&listed).await.is_empty());
    }

    #[tokio::test]
    async fn asks_a_forge_again_about_a_scope_it_has_just_changed_a_runner_of() {
        let runner = a_runner(REPOSITORY, "builder");
        let runtime = Arc::new(FakeRuntime::holding([runner.clone()]));
        let account = Arc::new(FakeAccount::default());
        let service = service(&runtime).with_account(account.clone());

        service.forge_view(&runner).await;
        service.forge_view(&runner).await;
        assert_eq!(account.listings_asked_for().len(), 1);

        let stopped = service.stop(runner.id()).await.unwrap();
        service.forge_view(&stopped).await;
        assert_eq!(account.listings_asked_for().len(), 2);

        let started = service.start(runner.id()).await.unwrap();
        service.forge_view(&started).await;
        assert_eq!(account.listings_asked_for().len(), 3);
    }
}
