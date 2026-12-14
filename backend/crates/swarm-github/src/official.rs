use swarm_application::ports::{
    EnvironmentVariable, LaunchSpec, OwnEngine, RestartPolicy, RunnerActivity, RunnerImage,
};
use swarm_domain::{
    Forge, ImageReference, LogLine, RegistrationToken, RunnerDefinition, RunnerLifecycle,
};

use crate::activity;

/// GitHub's own runner image, `ghcr.io/actions/actions-runner`: the
/// runner on Ubuntu, made for Actions Runner Controller.
///
/// The image has no entrypoint that registers the runner: its command is
/// a shell, left for a controller to run the runner's own scripts in. So
/// its containers run [`SCRIPT`] instead, which registers the runner the
/// first time a container starts and runs it every time, from what the
/// environment says.
#[derive(Debug, Clone)]
pub struct GitHubOfficialImage {
    image: ImageReference,
}

/// What a container of the official image runs.
///
/// The first start registers the runner (`config.sh`) from the
/// environment; a container started again finds the registration in
/// `.runner` and does not register twice, since the token it was given
/// has likely expired by then. `--replace`, so a runner recreated under a
/// name GitHub still lists, offline, takes that runner's place.
///
/// A runner that cannot register exits with 78,
/// [`Runner::UNREGISTERED_EXIT_CODE`], whatever `config.sh` exited with:
/// the panel stops such a runner rather than have it restarted, to be
/// refused again, for ever. Asked to stop while it registers, the script
/// waits for what registering comes to, so its exit says whether the
/// runner registered even then: 78 if it could not, 0 if it did, without
/// running it.
///
/// The token is unset before the runner runs, so the jobs it runs, which
/// inherit its environment, do not see it. `exec`, so the runner is the
/// process `docker stop` signals, and stops cleanly: the image sets
/// `RUNNER_MANUALLY_TRAP_SIG` for `run.sh` to pass the signal on.
///
/// [`Runner::UNREGISTERED_EXIT_CODE`]: swarm_domain::Runner::UNREGISTERED_EXIT_CODE
pub const SCRIPT: &str = r#"set -eu
if [ ! -f .runner ]; then
  set -- --unattended --replace --work _work \
    --url "$RUNNER_URL" --token "$RUNNER_TOKEN" --name "$RUNNER_NAME"
  if [ -n "${RUNNER_LABELS:-}" ]; then
    set -- "$@" --labels "$RUNNER_LABELS"
  fi
  if [ "${RUNNER_EPHEMERAL:-false}" = true ]; then
    set -- "$@" --ephemeral
  fi
  stopped=false
  trap 'stopped=true' TERM
  if ! ./config.sh "$@"; then
    echo "The runner could not register, and is stopped rather than restarted." >&2
    echo "Start it to try again while its token lasts, or delete it and create it again with a new token." >&2
    exit 78
  fi
  trap - TERM
  if [ "$stopped" = true ]; then
    exit 0
  fi
fi
unset RUNNER_TOKEN
exec ./run.sh
"#;

impl GitHubOfficialImage {
    /// The key the panel knows this image by.
    pub const KEY: &'static str = "github-official";

    /// The image pulled unless another tag (or a mirror of it) is given.
    pub const DEFAULT_IMAGE: &'static str = "ghcr.io/actions/actions-runner:latest";

    /// Where the runner keeps what its jobs work on: the checkouts, the
    /// actions and tools it downloads, and its jobs' temporary files. It
    /// is `--work _work` in [`SCRIPT`] that puts it there, in the runner's
    /// home.
    pub const WORK_DIRECTORY: &'static str = "/home/runner/_work";

    /// Where the image keeps the Node the runner mounts into its jobs'
    /// containers, to run JavaScript actions in them.
    pub const EXTERNALS_DIRECTORY: &'static str = "/home/runner/externals";

    /// Where the Docker CLI in the image looks for an engine.
    pub const ENGINE_SOCKET: &'static str = "/var/run/docker.sock";

    /// The image's `docker` group, which its `runner` user is in.
    pub const ENGINE_GROUP: u32 = 123;

    /// The image's `runner` user, whom the runner runs as.
    pub const RUNNER_USER: u32 = 1001;

    /// How many seconds a runner given an engine of its own waits for the
    /// engine to answer before it takes jobs: the engine is started with
    /// the runner, and takes a moment to listen.
    pub const ENGINE_WAIT_SECONDS: u32 = 120;

    /// The adapter for `image`, a tag of the official image or a mirror of
    /// it.
    pub fn new(image: ImageReference) -> Self {
        Self { image }
    }

    /// What a runner of the image and an engine of its own share.
    ///
    /// The work directory is the same files in both: it is what a job
    /// mounts into the containers it starts, and what the runner itself
    /// mounts into a `container:` job. The externals are a copy the engine
    /// is given, not the runner's own: a runner that updates itself moves
    /// its `externals` aside for the new ones, which it could not do with
    /// a directory shared with the engine.
    fn own_engine() -> OwnEngine {
        OwnEngine {
            shared: vec![Self::WORK_DIRECTORY.to_owned()],
            copied: vec![Self::EXTERNALS_DIRECTORY.to_owned()],
            socket: Self::ENGINE_SOCKET.to_owned(),
            group: Self::ENGINE_GROUP,
            user: Self::RUNNER_USER,
        }
    }
}

impl Default for GitHubOfficialImage {
    fn default() -> Self {
        Self::new(
            ImageReference::new(Self::DEFAULT_IMAGE)
                .expect("the default image is a valid reference"),
        )
    }
}

impl RunnerImage for GitHubOfficialImage {
    fn key(&self) -> &'static str {
        Self::KEY
    }

    fn description(&self) -> &'static str {
        "GitHub's official runner image: the Actions runner on Ubuntu, and nothing else"
    }

    fn forge(&self) -> Forge {
        Forge::GitHub
    }

    fn image(&self) -> &ImageReference {
        &self.image
    }

    fn launch_spec(&self, runner: &RunnerDefinition, token: &RegistrationToken) -> LaunchSpec {
        let ephemeral = runner.lifecycle().is_ephemeral();
        let mut environment = vec![
            EnvironmentVariable::plain("RUNNER_URL", runner.scope().to_string()),
            EnvironmentVariable::plain("RUNNER_NAME", runner.name().as_str()),
            EnvironmentVariable::plain("RUNNER_LABELS", runner.labels().to_comma_separated()),
            EnvironmentVariable::plain("RUNNER_EPHEMERAL", ephemeral.to_string()),
            EnvironmentVariable::secret("RUNNER_TOKEN", token.expose()),
        ];
        if runner.engine_access().is_own() {
            // Read by the image's `run.sh`, which then waits for `docker
            // ps` to answer before it starts the runner.
            environment.push(EnvironmentVariable::plain(
                "RUNNER_WAIT_FOR_DOCKER_IN_SECONDS",
                Self::ENGINE_WAIT_SECONDS.to_string(),
            ));
        }
        LaunchSpec {
            image: self.image.clone(),
            command: vec!["bash".to_owned(), "-c".to_owned(), SCRIPT.to_owned()],
            environment,
            restart: match runner.lifecycle() {
                RunnerLifecycle::Persistent => RestartPolicy::UnlessStopped,
                RunnerLifecycle::Ephemeral => RestartPolicy::Never,
            },
            own_engine: Some(Self::own_engine()),
        }
    }

    /// The image runs GitHub's own runner, which says when it takes a
    /// job and when the job is done; the `activity` module reads it.
    fn activity(&self, log: &[LogLine]) -> RunnerActivity {
        activity::read(log)
    }
}

#[cfg(test)]
mod tests {
    use swarm_domain::{
        EngineAccess, JobName, LogStream, RunnerId, RunnerLabels, RunnerName, RunnerScope,
    };

    use super::*;

    fn definition(labels: &str, lifecycle: RunnerLifecycle) -> RunnerDefinition {
        RunnerDefinition::new(
            RunnerId::generate(),
            Forge::GitHub,
            RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
            RunnerName::new("builder").unwrap(),
            RunnerLabels::parse_comma_separated(labels).unwrap(),
            lifecycle,
        )
    }

    fn spec(labels: &str, lifecycle: RunnerLifecycle) -> LaunchSpec {
        GitHubOfficialImage::default().launch_spec(
            &definition(labels, lifecycle),
            &RegistrationToken::new("AESOHC2S").unwrap(),
        )
    }

    fn variable<'a>(spec: &'a LaunchSpec, name: &str) -> &'a EnvironmentVariable {
        spec.environment
            .iter()
            .find(|variable| variable.name() == name)
            .unwrap_or_else(|| panic!("no {name} in the environment"))
    }

    #[test]
    fn runs_github_runners_from_the_official_image() {
        let image = GitHubOfficialImage::default();

        assert_eq!(image.key(), "github-official");
        assert_eq!(image.forge(), Forge::GitHub);
        assert_eq!(
            image.image().as_str(),
            "ghcr.io/actions/actions-runner:latest"
        );
    }

    #[test]
    fn runs_the_tag_or_mirror_it_is_given() {
        let image = GitHubOfficialImage::new(
            ImageReference::new("mirror.lan/actions-runner:2.338.2").unwrap(),
        );

        let spec = image.launch_spec(
            &definition("", RunnerLifecycle::Persistent),
            &RegistrationToken::new("AESOHC2S").unwrap(),
        );

        assert_eq!(spec.image.as_str(), "mirror.lan/actions-runner:2.338.2");
    }

    #[test]
    fn runs_its_registration_script_in_bash() {
        let spec = spec("", RunnerLifecycle::Persistent);

        assert_eq!(spec.command, ["bash", "-c", SCRIPT]);
    }

    #[test]
    fn tells_the_script_where_to_register_and_as_what() {
        let spec = spec("gpu,large", RunnerLifecycle::Persistent);

        assert_eq!(
            variable(&spec, "RUNNER_URL").value(),
            "https://github.com/otsobide/mindweaver"
        );
        assert_eq!(variable(&spec, "RUNNER_NAME").value(), "builder");
        assert_eq!(variable(&spec, "RUNNER_LABELS").value(), "gpu,large");
        assert_eq!(variable(&spec, "RUNNER_EPHEMERAL").value(), "false");
    }

    #[test]
    fn passes_the_token_as_a_secret() {
        let spec = spec("", RunnerLifecycle::Persistent);
        let token = variable(&spec, "RUNNER_TOKEN");

        assert_eq!(token.value(), "AESOHC2S");
        assert!(token.is_secret());
    }

    #[test]
    fn restarts_a_persistent_runner_unless_it_was_stopped() {
        let spec = spec("", RunnerLifecycle::Persistent);

        assert_eq!(spec.restart, RestartPolicy::UnlessStopped);
    }

    #[test]
    fn leaves_an_ephemeral_runner_stopped_once_its_job_is_done() {
        let spec = spec("", RunnerLifecycle::Ephemeral);

        assert_eq!(variable(&spec, "RUNNER_EPHEMERAL").value(), "true");
        assert_eq!(spec.restart, RestartPolicy::Never);
    }

    #[test]
    fn reads_the_job_its_runner_runs_in_what_the_runner_logged() {
        let log = |lines: &[&str]| -> Vec<LogLine> {
            lines
                .iter()
                .map(|line| LogLine::new(LogStream::Out, *line))
                .collect()
        };
        let image = GitHubOfficialImage::default();

        let waiting = image.activity(&log(&["2026-11-10 07:07:20Z: Listening for Jobs"]));
        let working = image.activity(&log(&[
            "2026-11-10 07:07:20Z: Listening for Jobs",
            "2026-11-10 07:09:02Z: Running job: test (ubuntu-24.04, 22)",
        ]));

        assert_eq!(waiting, RunnerActivity::Idle);
        assert_eq!(
            working,
            RunnerActivity::Running(Some(JobName::new("test (ubuntu-24.04, 22)").unwrap()))
        );
    }

    #[test]
    fn says_what_a_runner_and_an_engine_of_its_own_share() {
        let spec = spec("", RunnerLifecycle::Persistent);

        assert_eq!(
            spec.own_engine,
            Some(OwnEngine {
                shared: vec!["/home/runner/_work".to_owned()],
                copied: vec!["/home/runner/externals".to_owned()],
                socket: "/var/run/docker.sock".to_owned(),
                group: 123,
                user: 1001,
            })
        );
    }

    #[test]
    fn has_only_a_runner_given_an_engine_of_its_own_wait_for_it() {
        let image = GitHubOfficialImage::default();
        let token = RegistrationToken::new("AESOHC2S").unwrap();
        let waits = |access: EngineAccess| {
            let runner = definition("", RunnerLifecycle::Persistent).with_engine_access(access);
            image
                .launch_spec(&runner, &token)
                .environment
                .iter()
                .find(|variable| variable.name() == "RUNNER_WAIT_FOR_DOCKER_IN_SECONDS")
                .map(|variable| variable.value().to_owned())
        };

        assert_eq!(waits(EngineAccess::Own).as_deref(), Some("120"));
        assert_eq!(waits(EngineAccess::Host), None);
        assert_eq!(waits(EngineAccess::Isolated), None);
    }
}
