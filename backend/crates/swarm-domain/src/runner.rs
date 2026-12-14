use std::time::SystemTime;

use crate::{ImageReference, JobName, RunnerDefinition, RunnerId, RunnerStatus};

/// A runner as it is: what it was asked to be, the image it runs, the
/// state its container is in, and whether it is running a job, and
/// which, when that could be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runner {
    definition: RunnerDefinition,
    image: ImageReference,
    status: RunnerStatus,
    exit_code: Option<i64>,
    created_at: SystemTime,
    busy: bool,
    job: Option<JobName>,
}

impl Runner {
    /// The code a runner's container exits with when the runner could not
    /// register with its forge: `EX_CONFIG` of `sysexits.h`, which nothing
    /// a runner runs exits with on its own. A runner image's command exits
    /// with it for that and for nothing else, which is how such a runner
    /// is told from one that failed at its work, whatever its image.
    pub const UNREGISTERED_EXIT_CODE: i64 = 78;

    pub fn new(
        definition: RunnerDefinition,
        image: ImageReference,
        status: RunnerStatus,
        created_at: SystemTime,
    ) -> Self {
        Self {
            definition,
            image,
            status,
            exit_code: None,
            created_at,
            busy: false,
            job: None,
        }
    }

    /// The runner, with the code its container last exited with.
    #[must_use]
    pub fn with_exit_code(mut self, exit_code: i64) -> Self {
        self.exit_code = Some(exit_code);
        self
    }

    pub fn id(&self) -> RunnerId {
        self.definition.id()
    }

    pub fn definition(&self) -> &RunnerDefinition {
        &self.definition
    }

    pub fn image(&self) -> &ImageReference {
        &self.image
    }

    pub fn status(&self) -> RunnerStatus {
        self.status
    }

    /// The code the runner's container last exited with, while it is
    /// stopped or being restarted: 0 when it stopped cleanly, anything else
    /// when the runner failed, for one because it could not register.
    pub fn exit_code(&self) -> Option<i64> {
        self.exit_code
    }

    /// Whether the runner's container last exited because the runner
    /// could not register with its forge: its token expired or is another
    /// scope's, or the forge could not be reached. Starting it again will
    /// not help unless what kept it from registering has changed.
    pub fn could_not_register(&self) -> bool {
        self.exit_code == Some(Self::UNREGISTERED_EXIT_CODE)
    }

    pub fn created_at(&self) -> SystemTime {
        self.created_at
    }

    /// The runner, running `job`.
    ///
    /// Only a running runner runs a job: one that is stopped, paused or
    /// being restarted is left without one, whatever it is given, so no
    /// runner is ever said to be at work in a container that is not.
    #[must_use]
    pub fn with_job(mut self, job: JobName) -> Self {
        if self.status == RunnerStatus::Running {
            self.busy = true;
            self.job = Some(job);
        }
        self
    }

    /// The runner, running a job whose name could not be told: it is
    /// seen to be at work, and what it called the job is out of sight.
    /// As with [`Runner::with_job`], only a running runner runs one.
    #[must_use]
    pub fn with_unnamed_job(mut self) -> Self {
        if self.status == RunnerStatus::Running {
            self.busy = true;
        }
        self
    }

    /// Whether the runner is running a job, as far as could be told:
    /// what stopping it would cancel. `false` says no more than that it
    /// was not seen to run one: it may be waiting for a job, or be a
    /// runner whose work cannot be told from outside it.
    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// The name of the job the runner is running, when it runs one and
    /// its name could be told. A busy runner may have none: see
    /// [`Runner::with_unnamed_job`].
    pub fn job(&self) -> Option<&JobName> {
        self.job.as_ref()
    }

    /// Whether the runner took the one job it was to take, and is done: a
    /// runner taking a single job whose container exited with 0. One that
    /// failed, or could not register, is not: another in its place would
    /// likely do the same.
    pub fn finished_its_job(&self) -> bool {
        self.definition.lifecycle().is_ephemeral()
            && self.status == RunnerStatus::Exited
            && self.exit_code == Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Forge, RunnerLabels, RunnerLifecycle, RunnerName, RunnerScope};

    fn definition() -> RunnerDefinition {
        taking(RunnerLifecycle::Persistent)
    }

    fn taking(lifecycle: RunnerLifecycle) -> RunnerDefinition {
        RunnerDefinition::new(
            RunnerId::generate(),
            Forge::GitHub,
            RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
            RunnerName::new("builder").unwrap(),
            RunnerLabels::default(),
            lifecycle,
        )
    }

    #[test]
    fn is_identified_by_its_definitions_id() {
        let definition = definition();
        let id = definition.id();

        let runner = Runner::new(
            definition,
            ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
            RunnerStatus::Running,
            SystemTime::UNIX_EPOCH,
        );

        assert_eq!(runner.id(), id);
        assert_eq!(runner.status(), RunnerStatus::Running);
        assert_eq!(runner.exit_code(), None);
        assert!(!runner.is_busy());
        assert_eq!(runner.job(), None);
    }

    #[test]
    fn keeps_the_code_its_container_exited_with() {
        let runner = Runner::new(
            definition(),
            ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
            RunnerStatus::Exited,
            SystemTime::UNIX_EPOCH,
        )
        .with_exit_code(1);

        assert_eq!(runner.exit_code(), Some(1));
    }

    #[test]
    fn tells_a_runner_that_could_not_register_by_the_code_it_exited_with() {
        let exited = |code| {
            Runner::new(
                definition(),
                ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
                RunnerStatus::Exited,
                SystemTime::UNIX_EPOCH,
            )
            .with_exit_code(code)
        };
        let running = Runner::new(
            definition(),
            ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
            RunnerStatus::Running,
            SystemTime::UNIX_EPOCH,
        );

        assert!(exited(Runner::UNREGISTERED_EXIT_CODE).could_not_register());
        assert!(!exited(1).could_not_register());
        assert!(!exited(0).could_not_register());
        assert!(!running.could_not_register());
    }

    #[test]
    fn runs_the_job_it_is_given_while_it_is_running() {
        let job = JobName::new("test (ubuntu-24.04, 22)").unwrap();

        let runner = Runner::new(
            definition(),
            ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
            RunnerStatus::Running,
            SystemTime::UNIX_EPOCH,
        )
        .with_job(job.clone());

        assert!(runner.is_busy());
        assert_eq!(runner.job(), Some(&job));
    }

    #[test]
    fn runs_a_job_it_has_no_name_for() {
        let runner = Runner::new(
            definition(),
            ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
            RunnerStatus::Running,
            SystemTime::UNIX_EPOCH,
        )
        .with_unnamed_job();

        assert!(runner.is_busy());
        assert_eq!(runner.job(), None);
    }

    #[test]
    fn runs_no_job_unless_it_is_running() {
        let not_running = RunnerStatus::ALL
            .into_iter()
            .filter(|status| *status != RunnerStatus::Running);

        for status in not_running {
            let stopped = || {
                Runner::new(
                    definition(),
                    ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
                    status,
                    SystemTime::UNIX_EPOCH,
                )
            };
            let named = stopped().with_job(JobName::new("build").unwrap());
            let unnamed = stopped().with_unnamed_job();

            assert_eq!(named.job(), None, "{status:?}");
            assert!(!named.is_busy(), "{status:?}");
            assert!(!unnamed.is_busy(), "{status:?}");
        }
    }

    #[test]
    fn has_finished_its_job_once_a_runner_taking_one_exits_cleanly() {
        let runner = |lifecycle, status, code: Option<i64>| {
            let runner = Runner::new(
                taking(lifecycle),
                ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
                status,
                SystemTime::UNIX_EPOCH,
            );
            match code {
                Some(code) => runner.with_exit_code(code),
                None => runner,
            }
        };
        let ephemeral = RunnerLifecycle::Ephemeral;

        assert!(runner(ephemeral, RunnerStatus::Exited, Some(0)).finished_its_job());
        assert!(!runner(ephemeral, RunnerStatus::Exited, Some(1)).finished_its_job());
        assert!(
            !runner(
                ephemeral,
                RunnerStatus::Exited,
                Some(Runner::UNREGISTERED_EXIT_CODE)
            )
            .finished_its_job()
        );
        assert!(!runner(ephemeral, RunnerStatus::Running, None).finished_its_job());
        assert!(
            !runner(RunnerLifecycle::Persistent, RunnerStatus::Exited, Some(0)).finished_its_job()
        );
    }
}
