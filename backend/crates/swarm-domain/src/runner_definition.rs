use crate::{
    EngineAccess, Forge, GpuAccess, Replacement, RunnerId, RunnerLabels, RunnerLifecycle,
    RunnerLimits, RunnerName, RunnerScope,
};

/// What a runner is asked to be when it is created: everything about it
/// that stays the same for as long as it exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerDefinition {
    id: RunnerId,
    forge: Forge,
    scope: RunnerScope,
    name: RunnerName,
    labels: RunnerLabels,
    lifecycle: RunnerLifecycle,
    limits: RunnerLimits,
    engine_access: EngineAccess,
    gpu_access: GpuAccess,
    replacement: Replacement,
}

impl RunnerDefinition {
    pub fn new(
        id: RunnerId,
        forge: Forge,
        scope: RunnerScope,
        name: RunnerName,
        labels: RunnerLabels,
        lifecycle: RunnerLifecycle,
    ) -> Self {
        Self {
            id,
            forge,
            scope,
            name,
            labels,
            lifecycle,
            limits: RunnerLimits::none(),
            engine_access: EngineAccess::Isolated,
            gpu_access: GpuAccess::None,
            replacement: Replacement::Never,
        }
    }

    /// The same runner, limited to `limits` of its host.
    #[must_use]
    pub fn with_limits(mut self, limits: RunnerLimits) -> Self {
        self.limits = limits;
        self
    }

    /// The same runner, its jobs given `access` to an engine: the one it
    /// runs on, or one of its own.
    #[must_use]
    pub fn with_engine_access(mut self, access: EngineAccess) -> Self {
        self.engine_access = access;
        self
    }

    /// The same runner, its jobs given `access` to the GPUs of the host it
    /// runs on.
    #[must_use]
    pub fn with_gpu_access(mut self, access: GpuAccess) -> Self {
        self.gpu_access = access;
        self
    }

    /// The same runner, replaced as `replacement` says once it has
    /// finished a job.
    #[must_use]
    pub fn with_replacement(mut self, replacement: Replacement) -> Self {
        self.replacement = replacement;
        self
    }

    /// Another runner of this definition, all of it but the id: what a
    /// runner is replaced by.
    #[must_use]
    pub fn with_id(mut self, id: RunnerId) -> Self {
        self.id = id;
        self
    }

    pub fn id(&self) -> RunnerId {
        self.id
    }

    pub fn forge(&self) -> Forge {
        self.forge
    }

    pub fn scope(&self) -> &RunnerScope {
        &self.scope
    }

    pub fn name(&self) -> &RunnerName {
        &self.name
    }

    pub fn labels(&self) -> &RunnerLabels {
        &self.labels
    }

    pub fn lifecycle(&self) -> RunnerLifecycle {
        self.lifecycle
    }

    /// What it may use of its host; nothing is limited unless asked.
    pub fn limits(&self) -> RunnerLimits {
        self.limits
    }

    /// Which engine its jobs may use: the one it runs on, one of its own,
    /// or none, unless asked.
    pub fn engine_access(&self) -> EngineAccess {
        self.engine_access
    }

    /// Whether its jobs may use its host's GPUs; never, unless asked.
    pub fn gpu_access(&self) -> GpuAccess {
        self.gpu_access
    }

    /// Whether it is replaced once it has finished a job; never, unless
    /// asked.
    pub fn replacement(&self) -> Replacement {
        self.replacement
    }

    /// Whether `other` is another runner that would register under this
    /// one's name in this one's scope, which a forge allows only one runner
    /// to do: the second would take the first one's place.
    pub fn conflicts_with(&self, other: &Self) -> bool {
        self.id != other.id
            && self.forge == other.forge
            && self.scope.same_as(&other.scope)
            && self.name.same_as(&other.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition(url: &str, name: &str) -> RunnerDefinition {
        RunnerDefinition::new(
            RunnerId::generate(),
            Forge::GitHub,
            RunnerScope::parse_url(url).unwrap(),
            RunnerName::new(name).unwrap(),
            RunnerLabels::default(),
            RunnerLifecycle::Persistent,
        )
    }

    #[test]
    fn conflicts_with_another_runner_of_the_same_name_in_the_same_scope() {
        let first = definition("https://github.com/otsobide/mindweaver", "builder");
        let second = definition("https://github.com/Otsobide/MindWeaver", "Builder");

        assert!(first.conflicts_with(&second));
        assert!(second.conflicts_with(&first));
    }

    #[test]
    fn limits_nothing_unless_told_to() {
        let runner = definition("https://github.com/otsobide/mindweaver", "builder");

        assert!(runner.limits().is_none());
    }

    #[test]
    fn keeps_the_limits_it_is_given() {
        let limits = RunnerLimits::new(
            Some(crate::CpuLimit::parse("1.5").unwrap()),
            Some(crate::MemoryLimit::parse("4g").unwrap()),
        );

        let runner =
            definition("https://github.com/otsobide/mindweaver", "builder").with_limits(limits);

        assert_eq!(runner.limits(), limits);
    }

    #[test]
    fn gives_its_jobs_no_engine_unless_told_to() {
        let runner = definition("https://github.com/otsobide/mindweaver", "builder");

        assert_eq!(runner.engine_access(), EngineAccess::Isolated);
        for access in [EngineAccess::Host, EngineAccess::Own] {
            assert_eq!(
                runner.clone().with_engine_access(access).engine_access(),
                access
            );
        }
    }

    #[test]
    fn gives_its_jobs_no_gpu_unless_told_to() {
        let runner = definition("https://github.com/otsobide/mindweaver", "builder");

        assert_eq!(runner.gpu_access(), GpuAccess::None);
        assert_eq!(
            runner.with_gpu_access(GpuAccess::Host).gpu_access(),
            GpuAccess::Host
        );
    }

    #[test]
    fn is_not_replaced_unless_told_to() {
        let runner = definition("https://github.com/otsobide/mindweaver", "builder");

        assert_eq!(runner.replacement(), Replacement::Never);
        assert_eq!(
            runner
                .with_replacement(Replacement::AfterEachJob)
                .replacement(),
            Replacement::AfterEachJob
        );
    }

    #[test]
    fn is_the_same_runner_under_another_id_but_for_the_id() {
        let runner = definition("https://github.com/otsobide/mindweaver", "builder")
            .with_gpu_access(GpuAccess::Host)
            .with_replacement(Replacement::AfterEachJob);
        let id = RunnerId::generate();

        let another = runner.clone().with_id(id);

        assert_eq!(another.id(), id);
        assert_eq!(another.with_id(runner.id()), runner);
    }

    #[test]
    fn conflicts_with_the_runner_it_is_replaced_by() {
        let runner = definition("https://github.com/otsobide/mindweaver", "builder");

        let another = runner.clone().with_id(RunnerId::generate());

        assert!(runner.conflicts_with(&another));
    }

    #[test]
    fn does_not_conflict_with_itself() {
        let runner = definition("https://github.com/otsobide/mindweaver", "builder");

        assert!(!runner.conflicts_with(&runner.clone()));
    }

    #[test]
    fn does_not_conflict_with_a_runner_of_the_same_name_elsewhere() {
        let runner = definition("https://github.com/otsobide/mindweaver", "builder");

        for elsewhere in [
            definition("https://github.com/otsobide/other", "builder"),
            definition("https://github.com/otsobide", "builder"),
            definition("https://ghe.example.com/otsobide/mindweaver", "builder"),
        ] {
            assert!(!runner.conflicts_with(&elsewhere), "{}", elsewhere.scope());
        }
    }

    #[test]
    fn does_not_conflict_with_a_runner_of_another_name_in_the_same_scope() {
        let runner = definition("https://github.com/otsobide/mindweaver", "builder");

        assert!(!runner.conflicts_with(&definition(
            "https://github.com/otsobide/mindweaver",
            "builder-2"
        )));
    }
}
