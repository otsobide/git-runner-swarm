//! What a runner's forge says of it, and how long the panel takes the
//! forge's word for current before it asks again.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use swarm_domain::{Forge, Runner, RunnerId, RunnerScope};

use crate::ports::{ForgeAccount, ForgeRunner};

/// What a runner's forge says of it: whether it is registered there and
/// connected, and whether it is running a job. Not what its container is
/// doing, which the runtime says: a container can run while its runner
/// cannot reach its forge, and a forge can list a runner whose container
/// is long gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForgeView {
    pub status: ForgeStatus,
    /// Whether the forge has it running a job.
    pub busy: bool,
}

/// Whether a runner is registered with its forge, and connected to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForgeStatus {
    /// Registered and connected: waiting for jobs, or running one.
    Online,
    /// Registered, but not connected.
    Offline,
    /// Not listed by the forge at all: it never registered, has not yet,
    /// or was removed there, as a runner taking one job is after it.
    Unregistered,
}

impl ForgeStatus {
    /// `online`, `offline` or `unregistered`.
    pub fn as_str(self) -> &'static str {
        match self {
            ForgeStatus::Online => "online",
            ForgeStatus::Offline => "offline",
            ForgeStatus::Unregistered => "unregistered",
        }
    }
}

impl ForgeView {
    /// What the forge says of `runner`, given every runner it lists for
    /// the runner's scope: the one it lists under the runner's name,
    /// whatever the case, as forges tell names apart.
    fn of(runner: &Runner, listed: &[ForgeRunner]) -> Self {
        let name = runner.definition().name().as_str();
        match listed
            .iter()
            .find(|listed| listed.name.eq_ignore_ascii_case(name))
        {
            Some(listed) => Self {
                status: if listed.online {
                    ForgeStatus::Online
                } else {
                    ForgeStatus::Offline
                },
                busy: listed.busy,
            },
            None => Self {
                status: ForgeStatus::Unregistered,
                busy: false,
            },
        }
    }
}

/// How long what a forge said of a scope's runners is taken for current.
///
/// The panel lists its runners every five seconds for as long as it is
/// open, 720 times an hour, and GitHub answers a token 5000 requests an
/// hour, for everything the panel asks with it. Asked on every list, seven
/// scopes would spend them all. Asked once every 30 seconds, a scope costs
/// 120 requests an hour for each hundred runners GitHub lists there (a
/// page each), however many panels are open: the token lasts 40 scopes,
/// and what the panel shows of GitHub is never more than half a minute
/// old.
pub(crate) const VIEW_LIFE: Duration = Duration::from_secs(30);

/// For how long after the panel changes a runner of a scope (creates,
/// starts, stops, replaces or deletes one) it expects the forge to have
/// news of the scope, and how long it takes the forge's word for current
/// meanwhile: a runner just created registers within seconds, and is not
/// to be shown as unregistered for half a minute. At most six requests
/// more for each change.
pub(crate) const SETTLING_FOR: Duration = Duration::from_secs(30);
pub(crate) const SETTLING_LIFE: Duration = Duration::from_secs(5);

/// A scope of a forge, as what a forge said of it is remembered by:
/// without case, as forges tell owners and repositories apart.
type ScopeKey = (Forge, String);

fn key(forge: Forge, scope: &RunnerScope) -> ScopeKey {
    (forge, scope.to_string().to_lowercase())
}

/// What a forge answered about a scope's runners, or why it did not, and
/// when it was asked.
struct Answer {
    asked_at: Instant,
    runners: Result<Arc<[ForgeRunner]>, String>,
}

/// What forges last said of each scope's runners, remembered for a short
/// while, so that listing the panel's runners asks each forge once for
/// each scope, and not at every list.
///
/// A forge that does not answer is remembered as well, for as long: it is
/// not asked again at once, the runners of the scope are answered without
/// its word, and the panel says so in its log once, when it starts, not
/// at every list.
#[derive(Default)]
pub(crate) struct ForgeViews {
    /// Held while forges are asked, so of two lists at once the second
    /// waits for what the first is told rather than ask the same.
    answers: futures_util::lock::Mutex<HashMap<ScopeKey, Answer>>,
    /// When the panel last changed a runner of each scope. Never held
    /// while a forge is asked: what changes a runner does not wait on a
    /// forge.
    changed: std::sync::Mutex<HashMap<ScopeKey, Instant>>,
}

impl ForgeViews {
    /// What its forge says of each of `runners`, by the runner's id. A
    /// runner is left out when `account_for` finds no account on its
    /// forge, or when the forge could not be asked.
    pub(crate) async fn of<'a>(
        &self,
        runners: &[Runner],
        account_for: impl Fn(&Runner) -> Option<&'a dyn ForgeAccount>,
        now: Instant,
    ) -> HashMap<RunnerId, ForgeView> {
        let mut scopes: HashMap<ScopeKey, (&RunnerScope, &dyn ForgeAccount)> = HashMap::new();
        for runner in runners {
            if let Some(account) = account_for(runner) {
                let definition = runner.definition();
                scopes
                    .entry(key(definition.forge(), definition.scope()))
                    .or_insert((definition.scope(), account));
            }
        }
        if scopes.is_empty() {
            return HashMap::new();
        }

        let mut answers = self.answers.lock().await;
        let stale: Vec<(&ScopeKey, &RunnerScope, &dyn ForgeAccount)> = scopes
            .iter()
            .filter(|(key, _)| !self.is_current(answers.get(*key), key, now))
            .map(|(key, (scope, account))| (key, *scope, *account))
            .collect();
        // Every scope at once: a forge that does not answer is waited for
        // once, not once for each scope.
        let asked = join_all(
            stale
                .iter()
                .map(|(_, scope, account)| account.runners(scope)),
        )
        .await;
        for ((key, scope, _), runners) in stale.into_iter().zip(asked) {
            let runners = runners.map(Arc::from).map_err(|error| error.to_string());
            let failed_before = answers
                .get(key)
                .and_then(|answer| answer.runners.as_ref().err());
            match (&runners, failed_before) {
                (Err(reason), before) if before != Some(reason) => tracing::warn!(
                    %scope,
                    "the runners of this scope are shown without what their forge says of them: {reason}"
                ),
                (Ok(_), Some(_)) => {
                    tracing::info!(%scope, "the forge of this scope's runners answers again");
                }
                _ => {}
            }
            answers.insert(
                key.clone(),
                Answer {
                    asked_at: now,
                    runners,
                },
            );
        }

        runners
            .iter()
            .filter_map(|runner| {
                let definition = runner.definition();
                let answer = answers.get(&key(definition.forge(), definition.scope()))?;
                let listed = answer.runners.as_ref().ok()?;
                Some((runner.id(), ForgeView::of(runner, listed)))
            })
            .collect()
    }

    /// Notes that the panel has just changed a runner of `scope`: what
    /// its forge said of the scope before is current no more.
    pub(crate) fn changed(&self, forge: Forge, scope: &RunnerScope, now: Instant) {
        self.changed
            .lock()
            .expect("nothing panics holding the lock")
            .insert(key(forge, scope), now);
    }

    /// Forgets what was said of every scope none of `runners` serves, so
    /// what is remembered does not outgrow the runners there are.
    pub(crate) fn forget_all_but(&self, runners: &[Runner]) {
        let served: HashSet<ScopeKey> = runners
            .iter()
            .map(|runner| key(runner.definition().forge(), runner.definition().scope()))
            .collect();
        self.changed
            .lock()
            .expect("nothing panics holding the lock")
            .retain(|key, _| served.contains(key));
        // Left for the next time if forges are being asked just now.
        if let Some(mut answers) = self.answers.try_lock() {
            answers.retain(|key, _| served.contains(key));
        }
    }

    /// Whether what a forge said of a scope can still be taken for how
    /// things are: it was asked since the panel last changed a runner
    /// there, and not too long ago.
    fn is_current(&self, answer: Option<&Answer>, key: &ScopeKey, now: Instant) -> bool {
        let Some(answer) = answer else {
            return false;
        };
        let changed_at = self
            .changed
            .lock()
            .expect("nothing panics holding the lock")
            .get(key)
            .copied();
        let life = match changed_at {
            Some(changed_at) if answer.asked_at <= changed_at => return false,
            Some(changed_at) if now.saturating_duration_since(changed_at) < SETTLING_FOR => {
                SETTLING_LIFE
            }
            _ => VIEW_LIFE,
        };
        now.saturating_duration_since(answer.asked_at) < life
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeAccount, a_runner};

    const REPOSITORY: &str = "https://github.com/otsobide/mindweaver";
    const OWNER: &str = "https://github.com/otsobide";
    const SECOND: Duration = Duration::from_secs(1);
    /// A second short of how long a forge's word is taken for current.
    const ALMOST_A_LIFE: Duration = Duration::from_secs(VIEW_LIFE.as_secs() - 1);

    fn listed(name: &str, online: bool, busy: bool) -> ForgeRunner {
        ForgeRunner {
            name: name.to_owned(),
            online,
            busy,
        }
    }

    /// What `account` says of `runners` at `now`, asked through `views`.
    async fn views_of(
        views: &ForgeViews,
        account: &FakeAccount,
        runners: &[Runner],
        now: Instant,
    ) -> HashMap<RunnerId, ForgeView> {
        views
            .of(runners, |_| Some(account as &dyn ForgeAccount), now)
            .await
    }

    /// How many times `account` was asked for the runners of `runner`'s
    /// scope.
    fn times_asked_about(account: &FakeAccount, runner: &Runner) -> usize {
        account
            .listings_asked_for()
            .iter()
            .filter(|scope| scope.same_as(runner.definition().scope()))
            .count()
    }

    #[tokio::test]
    async fn says_what_the_forge_lists_each_runner_as_by_its_name_in_any_case() {
        let account = FakeAccount::default();
        account.lists(
            REPOSITORY,
            [
                listed("Idle", true, false),
                listed("busy", true, true),
                listed("away", false, false),
                listed("someone-elses", true, true),
            ],
        );
        let runners = [
            a_runner(REPOSITORY, "idle"),
            a_runner(REPOSITORY, "busy"),
            a_runner(REPOSITORY, "away"),
            a_runner(REPOSITORY, "never-registered"),
        ];

        let views = views_of(&ForgeViews::default(), &account, &runners, Instant::now()).await;

        let view = |status, busy| ForgeView { status, busy };
        assert_eq!(views[&runners[0].id()], view(ForgeStatus::Online, false));
        assert_eq!(views[&runners[1].id()], view(ForgeStatus::Online, true));
        assert_eq!(views[&runners[2].id()], view(ForgeStatus::Offline, false));
        assert_eq!(
            views[&runners[3].id()],
            view(ForgeStatus::Unregistered, false)
        );
    }

    #[tokio::test]
    async fn asks_the_forge_once_for_each_scope_and_not_for_each_runner() {
        let account = FakeAccount::default();
        let runners = [
            a_runner(REPOSITORY, "builder"),
            a_runner("https://github.com/Otsobide/MindWeaver", "tester"),
            a_runner(OWNER, "shared"),
        ];

        let views = views_of(&ForgeViews::default(), &account, &runners, Instant::now()).await;

        assert_eq!(views.len(), 3);
        assert_eq!(account.listings_asked_for().len(), 2);
    }

    #[tokio::test]
    async fn takes_the_forges_word_for_current_for_a_short_while() {
        let account = FakeAccount::default();
        let views = ForgeViews::default();
        let runners = [a_runner(REPOSITORY, "builder")];
        let asked = Instant::now();

        views_of(&views, &account, &runners, asked).await;
        account.lists(REPOSITORY, [listed("builder", true, true)]);
        let within = views_of(&views, &account, &runners, asked + ALMOST_A_LIFE).await;
        let after = views_of(&views, &account, &runners, asked + VIEW_LIFE).await;

        assert_eq!(within[&runners[0].id()].status, ForgeStatus::Unregistered);
        assert_eq!(after[&runners[0].id()].status, ForgeStatus::Online);
        assert_eq!(account.listings_asked_for().len(), 2);
    }

    #[tokio::test]
    async fn asks_again_once_the_panel_has_changed_a_runner_of_the_scope() {
        let account = FakeAccount::default();
        let views = ForgeViews::default();
        let runners = [a_runner(REPOSITORY, "builder"), a_runner(OWNER, "shared")];
        let asked = Instant::now();

        views_of(&views, &account, &runners, asked).await;
        views.changed(
            Forge::GitHub,
            runners[0].definition().scope(),
            asked + SECOND,
        );
        views_of(&views, &account, &runners, asked + 2 * SECOND).await;

        assert_eq!(times_asked_about(&account, &runners[0]), 2);
        assert_eq!(times_asked_about(&account, &runners[1]), 1);
    }

    #[tokio::test]
    async fn keeps_asking_often_while_a_scope_it_changed_settles() {
        let account = FakeAccount::default();
        let views = ForgeViews::default();
        let runners = [a_runner(REPOSITORY, "builder")];
        let changed = Instant::now();
        views.changed(Forge::GitHub, runners[0].definition().scope(), changed);

        views_of(&views, &account, &runners, changed + SECOND).await;
        views_of(&views, &account, &runners, changed + 2 * SECOND).await;
        assert_eq!(account.listings_asked_for().len(), 1);

        views_of(&views, &account, &runners, changed + SECOND + SETTLING_LIFE).await;
        assert_eq!(account.listings_asked_for().len(), 2);

        // Settled: what it is told now, it takes for current for as long
        // as ever.
        let settled = changed + SETTLING_FOR;
        views_of(&views, &account, &runners, settled).await;
        views_of(&views, &account, &runners, settled + ALMOST_A_LIFE).await;
        assert_eq!(account.listings_asked_for().len(), 3);
    }

    #[tokio::test]
    async fn answers_nothing_of_a_scope_its_forge_cannot_be_asked_about_and_does_not_insist() {
        let account = FakeAccount::default();
        account.fail();
        let views = ForgeViews::default();
        let runners = [a_runner(REPOSITORY, "builder")];
        let asked = Instant::now();

        let unanswered = views_of(&views, &account, &runners, asked).await;
        let still = views_of(&views, &account, &runners, asked + SECOND).await;
        account.recover();
        let answered = views_of(&views, &account, &runners, asked + VIEW_LIFE).await;

        assert!(unanswered.is_empty());
        assert!(still.is_empty());
        assert_eq!(account.listings_asked_for().len(), 2);
        assert_eq!(answered[&runners[0].id()].status, ForgeStatus::Unregistered);
    }

    #[tokio::test]
    async fn leaves_out_a_runner_the_panel_has_no_account_on_the_forge_of() {
        let account = FakeAccount::default();
        let runners = [
            a_runner(REPOSITORY, "builder"),
            a_runner("https://ghe.example.com/otsobide/mindweaver", "elsewhere"),
        ];

        let views = ForgeViews::default()
            .of(
                &runners,
                |runner| {
                    (runner.definition().scope().forge() == account.address())
                        .then_some(&account as &dyn ForgeAccount)
                },
                Instant::now(),
            )
            .await;

        assert_eq!(views.keys().copied().collect::<Vec<_>>(), [runners[0].id()]);
        assert_eq!(account.listings_asked_for().len(), 1);
    }

    #[tokio::test]
    async fn forgets_what_was_said_of_scopes_no_runner_serves_any_more() {
        let account = FakeAccount::default();
        let views = ForgeViews::default();
        let runners = [a_runner(REPOSITORY, "builder"), a_runner(OWNER, "shared")];
        let asked = Instant::now();
        views_of(&views, &account, &runners, asked).await;

        views.forget_all_but(&runners[..1]);
        views_of(&views, &account, &runners, asked + SECOND).await;

        assert_eq!(times_asked_about(&account, &runners[0]), 1);
        assert_eq!(times_asked_about(&account, &runners[1]), 2);
    }
}
