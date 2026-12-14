//! What the API takes and answers, as JSON, and how it is read into the
//! application's commands and the domain's value objects. Values are
//! checked by the value objects themselves, so the API refuses exactly
//! what the domain does, with the domain's reasons.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use swarm_application::{CreateRunner, ForgeView, ImagePull, ImageState};
use swarm_domain::{
    CpuLimit, EngineAccess, GpuAccess, InvalidValue, LogCursor, LogLine, LogTail, MemoryLimit,
    OwnerName, RegistrationToken, Replacement, RepositoryName, Runner, RunnerFilter, RunnerLabel,
    RunnerLabels, RunnerLifecycle, RunnerLimits, RunnerName, RunnerScope,
};

/// A runner, as the API answers it.
#[derive(Debug, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a yes or no of the API's own, not one state told in parts"
)]
pub(crate) struct RunnerResponse {
    id: String,
    forge: &'static str,
    /// The URL the runner registers with.
    url: String,
    owner: String,
    repository: Option<String>,
    /// `owner` or `repository`.
    scope: &'static str,
    name: String,
    labels: Vec<String>,
    lifecycle: &'static str,
    /// The most CPUs it may use, `1.5`; `null` for no limit.
    cpus: Option<String>,
    /// The most memory it may use, `4g`; `null` for no limit.
    memory: Option<String>,
    /// Whether its jobs are given the host's Docker: what `docker` says,
    /// as it was said before there was another Docker to give.
    host_docker: bool,
    /// Whether its jobs are given the host's GPUs.
    host_gpu: bool,
    image: String,
    status: &'static str,
    exit_code: Option<i64>,
    /// Whether it last exited because it could not register.
    registration_failed: bool,
    /// Seconds since the Unix epoch.
    created_at: u64,
    /// Whether it is running a job, as far as its log tells.
    busy: bool,
    /// The name of the job it is running, as it says in its log; `null`
    /// when it runs none, or when its name cannot be told.
    job: Option<String>,
    /// Whether it is replaced by a new runner once it has finished its
    /// job.
    replace: bool,
    /// What GitHub says of it; `null` when the panel has no account on
    /// GitHub, or could not ask it.
    github: Option<ForgeViewResponse>,
    /// Which Docker its jobs are given: `none`, `host` or `own`.
    docker: &'static str,
}

/// What a runner's forge says of it, as the API answers it.
#[derive(Debug, Serialize)]
struct ForgeViewResponse {
    /// `online`, `offline`, or `unregistered` when the forge does not
    /// list the runner at all.
    status: &'static str,
    /// Whether the forge has it running a job.
    busy: bool,
}

impl RunnerResponse {
    /// The runner, with what its forge says of it, if it was asked and
    /// answered.
    pub(crate) fn seen_by_its_forge(mut self, view: Option<ForgeView>) -> Self {
        self.github = view.map(|view| ForgeViewResponse {
            status: view.status.as_str(),
            busy: view.busy,
        });
        self
    }
}

impl From<&Runner> for RunnerResponse {
    fn from(runner: &Runner) -> Self {
        let definition = runner.definition();
        let scope = definition.scope();
        Self {
            id: runner.id().to_string(),
            forge: definition.forge().as_str(),
            url: scope.to_string(),
            owner: scope.owner().to_string(),
            repository: scope.repository().map(ToString::to_string),
            scope: scope.kind().as_str(),
            name: definition.name().to_string(),
            labels: definition
                .labels()
                .iter()
                .map(ToString::to_string)
                .collect(),
            lifecycle: definition.lifecycle().as_str(),
            cpus: definition.limits().cpus().map(|cpus| cpus.to_string()),
            memory: definition
                .limits()
                .memory()
                .map(|memory| memory.to_string()),
            host_docker: definition.engine_access().is_host(),
            host_gpu: definition.gpu_access().is_host(),
            image: runner.image().to_string(),
            status: runner.status().as_str(),
            exit_code: runner.exit_code(),
            registration_failed: runner.could_not_register(),
            created_at: seconds_since_epoch(runner.created_at()),
            busy: runner.is_busy(),
            job: runner.job().map(ToString::to_string),
            replace: definition.replacement().is_after_each_job(),
            github: None,
            docker: definition.engine_access().as_str(),
        }
    }
}

fn seconds_since_epoch(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// A runner image runners can be created from, and what the engine has
/// of it, as the API answers it.
#[derive(Debug, Serialize)]
pub(crate) struct ImageResponse {
    key: String,
    forge: &'static str,
    image: String,
    description: String,
    /// Whether the engine has it, so a runner is created from it without
    /// a pull.
    present: bool,
    /// The pull last asked for of it, under way or failed; `null` when
    /// it ended well, or none was asked for.
    pull: Option<PullResponse>,
}

/// The pull of an image, as the API answers it: `status` says which of
/// the two it is.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
enum PullResponse {
    Pulling {
        /// Hundredths of the way, 0 to 100; `null` while the engine
        /// cannot say.
        progress: Option<u8>,
    },
    Failed {
        /// Why, as the engine said it.
        error: String,
    },
}

impl From<&ImageState> for ImageResponse {
    fn from(image: &ImageState) -> Self {
        Self {
            key: image.key.clone(),
            forge: image.forge.as_str(),
            image: image.image.to_string(),
            description: image.description.clone(),
            present: image.present,
            pull: image.pull.as_ref().map(|pull| match pull {
                ImagePull::Pulling(progress) => PullResponse::Pulling {
                    progress: progress.as_percent(),
                },
                ImagePull::Failed(reason) => PullResponse::Failed {
                    error: reason.clone(),
                },
            }),
        }
    }
}

/// A forge runners can be made for, and whether the panel has an account
/// on it, as the API answers it.
#[derive(Debug, Serialize)]
pub(crate) struct ForgeResponse {
    pub(crate) forge: &'static str,
    /// Whether the panel has an account on it: whether it can ask it for
    /// registration tokens, so a runner needs none given.
    pub(crate) account: bool,
}

/// What a runner is to be created as, as the API takes it. Its token is
/// never logged: the type has no `Debug`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateRunnerRequest {
    #[serde(default = "github")]
    forge: String,
    url: String,
    name: String,
    /// The token it registers with. Left out or blank, the panel asks
    /// the runner's forge for one, which takes an account there.
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    labels: Vec<String>,
    /// `persistent`, unless `ephemeral` is asked for.
    #[serde(default)]
    lifecycle: Option<String>,
    /// The most CPUs it may use, as a number or a string: `1.5`.
    #[serde(default)]
    cpus: Option<Cpus>,
    /// The most memory it may use: `4g`, `512m`.
    #[serde(default)]
    memory: Option<String>,
    /// Whether its jobs are given the host's Docker: how it was asked
    /// before there was another Docker to give, and still taken. `docker`
    /// asks the same and more; given both, they must agree.
    #[serde(default)]
    host_docker: Option<bool>,
    /// Whether its jobs are given the host's GPUs; not unless asked.
    #[serde(default)]
    host_gpu: bool,
    /// The key of the image to create the runner from; the forge's default
    /// unless given.
    #[serde(default)]
    image: Option<String>,
    /// Whether it is replaced by a new runner once it has finished its
    /// job; not unless asked.
    #[serde(default)]
    replace: bool,
    /// Which Docker its jobs are given: `none` unless asked, `host` for
    /// the host's, or `own` for one of the runner's own.
    #[serde(default)]
    docker: Option<String>,
}

fn github() -> String {
    "github".to_owned()
}

/// A number of CPUs, as JSON gives it: a number (`1.5`), or a string
/// (`"1.5"`), as a form sends it.
#[derive(Deserialize)]
#[serde(untagged)]
enum Cpus {
    Number(serde_json::Number),
    Text(String),
}

impl Cpus {
    fn into_text(self) -> String {
        match self {
            Cpus::Number(number) => number.to_string(),
            Cpus::Text(text) => text,
        }
    }
}

impl CreateRunnerRequest {
    /// The command the request asks for. Spaces around the name and the
    /// labels are ignored, as are empty labels, an empty image and an
    /// empty token, as a form sends them.
    pub(crate) fn into_command(self) -> Result<CreateRunner, InvalidValue> {
        let labels = self
            .labels
            .iter()
            .map(|label| label.trim())
            .filter(|label| !label.is_empty())
            .map(RunnerLabel::new)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(CreateRunner {
            forge: self.forge.parse()?,
            scope: RunnerScope::parse_url(&self.url)?,
            name: RunnerName::new(self.name.trim())?,
            labels: RunnerLabels::new(labels),
            lifecycle: present(self.lifecycle)
                .map_or(Ok(RunnerLifecycle::default()), |lifecycle| {
                    lifecycle.parse()
                })?,
            limits: RunnerLimits::new(
                present(self.cpus.map(Cpus::into_text))
                    .map(|cpus| CpuLimit::parse(&cpus))
                    .transpose()?,
                present(self.memory)
                    .map(|memory| MemoryLimit::parse(&memory))
                    .transpose()?,
            ),
            engine_access: match present(self.docker) {
                Some(docker) => docker.parse()?,
                None if self.host_docker == Some(true) => EngineAccess::Host,
                None => EngineAccess::Isolated,
            },
            gpu_access: if self.host_gpu {
                GpuAccess::Host
            } else {
                GpuAccess::None
            },
            token: present(self.token)
                .map(RegistrationToken::new)
                .transpose()?,
            image: present(self.image),
            replacement: if self.replace {
                Replacement::AfterEachJob
            } else {
                Replacement::Never
            },
        })
    }

    /// Why the request cannot be taken, when its two ways of saying which
    /// Docker the runner's jobs are given do not say the same: `docker`
    /// asking for the host's while `host_docker` refuses it, or the
    /// reverse. Neither could be followed without ignoring the other.
    pub(crate) fn contradiction(&self) -> Option<String> {
        let docker = self.docker.as_deref().map(str::trim)?;
        let host_docker = self.host_docker?;
        (!docker.is_empty() && docker.eq_ignore_ascii_case("host") != host_docker).then(|| {
            format!(
                "`docker` is `{docker}` and `host_docker` is `{host_docker}`, which do not say the same: leave `host_docker` out, or have it agree"
            )
        })
    }
}

/// Which runners to list, as query parameters, each optional. An empty
/// one is no criterion, as a form with a blank field sends it.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListQuery {
    forge: Option<String>,
    owner: Option<String>,
    repository: Option<String>,
    /// `owner` or `repository`.
    scope: Option<String>,
    status: Option<String>,
    label: Option<String>,
    /// Text to look for in runners' names and URLs.
    q: Option<String>,
}

impl ListQuery {
    pub(crate) fn into_filter(self) -> Result<RunnerFilter, InvalidValue> {
        let mut filter = RunnerFilter::any();
        if let Some(forge) = present(self.forge) {
            filter = filter.with_forge(forge.parse()?);
        }
        if let Some(owner) = present(self.owner) {
            filter = filter.with_owner(OwnerName::new(owner)?);
        }
        if let Some(repository) = present(self.repository) {
            filter = filter.with_repository(RepositoryName::new(repository)?);
        }
        if let Some(scope) = present(self.scope) {
            filter = filter.with_kind(scope.parse()?);
        }
        if let Some(status) = present(self.status) {
            filter = filter.with_status(status.parse()?);
        }
        if let Some(label) = present(self.label) {
            filter = filter.with_label(RunnerLabel::new(label)?);
        }
        if let Some(text) = present(self.q) {
            filter = filter.with_search(&text);
        }
        Ok(filter)
    }
}

/// How much of a runner's log to read, as query parameters.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LogsQuery {
    /// How many of the latest lines; 200 unless given.
    lines: Option<String>,
}

impl LogsQuery {
    pub(crate) fn into_tail(self) -> Result<LogTail, InvalidValue> {
        present(self.lines).map_or(Ok(LogTail::default()), |lines| LogTail::parse(&lines))
    }
}

/// A runner's latest log lines, oldest first, as the API answers them.
#[derive(Debug, Serialize)]
pub(crate) struct LogsResponse {
    lines: Vec<LogLineResponse>,
}

/// One line of a runner's log, as the API answers it.
#[derive(Debug, Serialize)]
pub(crate) struct LogLineResponse {
    /// `stdout` or `stderr`.
    stream: &'static str,
    text: String,
    /// When it was logged, in UTC, to the millisecond:
    /// `2026-11-10T07:07:20.123Z`; `null` when the runtime does not say.
    time: Option<String>,
}

impl From<&LogLine> for LogLineResponse {
    fn from(line: &LogLine) -> Self {
        Self {
            stream: line.stream().as_str(),
            text: line.text().to_owned(),
            time: line.time().map(|time| format!("{time:.3}")),
        }
    }
}

impl From<&[LogLine]> for LogsResponse {
    fn from(lines: &[LogLine]) -> Self {
        Self {
            lines: lines.iter().map(LogLineResponse::from).collect(),
        }
    }
}

/// Where to begin following a runner's log, as query parameters.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FollowQuery {
    /// How many of the latest lines to begin with; 200 unless given.
    lines: Option<String>,
    /// Where the client got to, as the id of the last line it has: the
    /// lines after it are what it is given.
    after: Option<String>,
}

impl FollowQuery {
    pub(crate) fn into_parts(self) -> Result<(LogTail, Option<LogCursor>), InvalidValue> {
        let tail =
            present(self.lines).map_or(Ok(LogTail::default()), |lines| LogTail::parse(&lines))?;
        let after = present(self.after)
            .map(|after| LogCursor::parse(&after))
            .transpose()?;
        Ok((tail, after))
    }
}

/// The value, trimmed, unless there is none or it is blank.
fn present(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use swarm_application::ports::PullProgress;
    use swarm_domain::{
        Forge, ImageReference, RunnerDefinition, RunnerId, RunnerStatus, ScopeKind,
    };

    use super::*;

    fn request(body: Value) -> CreateRunnerRequest {
        serde_json::from_value(body).unwrap()
    }

    fn query(body: Value) -> ListQuery {
        serde_json::from_value(body).unwrap()
    }

    fn minimal() -> Value {
        json!({
            "url": "https://github.com/otsobide/mindweaver",
            "name": "builder",
            "token": "AESOHC2S",
        })
    }

    fn field_refused(body: Value) -> &'static str {
        request(body).into_command().map(drop).unwrap_err().field()
    }

    #[test]
    fn reads_a_minimal_request_with_the_defaults() {
        let command = request(minimal()).into_command().unwrap();

        assert_eq!(command.forge, Forge::GitHub);
        assert_eq!(
            command.scope.to_string(),
            "https://github.com/otsobide/mindweaver"
        );
        assert_eq!(command.name.as_str(), "builder");
        assert_eq!(command.token.unwrap().expose(), "AESOHC2S");
        assert_eq!(command.replacement, Replacement::Never);
        assert!(command.labels.is_empty());
        assert_eq!(command.lifecycle, RunnerLifecycle::Persistent);
        assert!(command.limits.is_none());
        assert_eq!(command.engine_access, EngineAccess::Isolated);
        assert_eq!(command.gpu_access, GpuAccess::None);
        assert_eq!(command.image, None);
    }

    #[test]
    fn reads_every_field_a_request_can_give() {
        let command = request(json!({
            "forge": "github",
            "url": "https://github.com/otsobide",
            "name": "  shared  ",
            "token": "AESOHC2S",
            "labels": ["gpu", " large ", ""],
            "lifecycle": "ephemeral",
            "cpus": "1.5",
            "memory": "4g",
            "host_docker": true,
            "host_gpu": true,
            "image": "github-official",
            "replace": true,
        }))
        .into_command()
        .unwrap();

        assert_eq!(command.name.as_str(), "shared");
        assert_eq!(command.labels.to_comma_separated(), "gpu,large");
        assert_eq!(command.lifecycle, RunnerLifecycle::Ephemeral);
        assert_eq!(command.limits.cpus().unwrap().millis(), 1500);
        assert_eq!(command.limits.memory().unwrap().to_string(), "4g");
        assert_eq!(command.engine_access, EngineAccess::Host);
        assert_eq!(command.gpu_access, GpuAccess::Host);
        assert_eq!(command.image.as_deref(), Some("github-official"));
        assert_eq!(command.replacement, Replacement::AfterEachJob);
    }

    #[test]
    fn takes_a_token_left_out_or_blank_for_none_given() {
        let mut left_out = minimal();
        left_out.as_object_mut().unwrap().remove("token");
        let mut blank = minimal();
        blank["token"] = json!("  ");
        let mut null = minimal();
        null["token"] = Value::Null;

        for body in [left_out, blank, null] {
            assert!(request(body).into_command().unwrap().token.is_none());
        }
    }

    #[test]
    fn reads_a_number_of_cpus_given_as_a_number() {
        let mut body = minimal();
        body["cpus"] = json!(0.5);

        let limits = request(body).into_command().unwrap().limits;

        assert_eq!(limits.cpus().unwrap().millis(), 500);
    }

    #[test]
    fn takes_blank_limits_for_none() {
        let mut body = minimal();
        body["cpus"] = json!(" ");
        body["memory"] = json!("");

        assert!(request(body).into_command().unwrap().limits.is_none());
    }

    #[test]
    fn takes_a_blank_image_for_the_forges_default() {
        let mut body = minimal();
        body["image"] = json!("  ");

        assert_eq!(request(body).into_command().unwrap().image, None);
    }

    #[test]
    fn refuses_a_request_with_the_domains_reasons() {
        for (field, value, refused) in [
            ("url", json!("github.com/otsobide"), "URL"),
            ("name", json!("two words"), "runner name"),
            ("token", json!("two words"), "registration token"),
            ("labels", json!(["gpu,large"]), "label"),
            ("lifecycle", json!("forever"), "lifecycle"),
            ("forge", json!("gitlab"), "forge"),
            ("cpus", json!("lots"), "CPU limit"),
            ("cpus", json!(-1), "CPU limit"),
            ("memory", json!("4x"), "memory limit"),
            ("docker", json!("root"), "engine access"),
        ] {
            let mut body = minimal();
            body[field] = value;
            assert_eq!(field_refused(body), refused, "{field}");
        }
    }

    #[test]
    fn reads_which_docker_a_runners_jobs_are_given() {
        for (docker, expected) in [
            ("none", EngineAccess::Isolated),
            ("host", EngineAccess::Host),
            ("own", EngineAccess::Own),
            (" Own ", EngineAccess::Own),
            ("", EngineAccess::Isolated),
        ] {
            let mut body = minimal();
            body["docker"] = json!(docker);

            let command = request(body).into_command().unwrap();

            assert_eq!(command.engine_access, expected, "{docker}");
        }
    }

    #[test]
    fn still_reads_whether_a_runners_jobs_are_given_the_hosts_docker() {
        for (host_docker, expected) in [(true, EngineAccess::Host), (false, EngineAccess::Isolated)]
        {
            let mut body = minimal();
            body["host_docker"] = json!(host_docker);

            let request = request(body);

            assert_eq!(request.contradiction(), None);
            assert_eq!(request.into_command().unwrap().engine_access, expected);
        }
    }

    #[test]
    fn takes_both_ways_of_asking_for_docker_when_they_agree() {
        for (docker, host_docker, expected) in [
            ("host", true, EngineAccess::Host),
            ("own", false, EngineAccess::Own),
            ("none", false, EngineAccess::Isolated),
            ("", true, EngineAccess::Host),
        ] {
            let mut body = minimal();
            body["docker"] = json!(docker);
            body["host_docker"] = json!(host_docker);

            let request = request(body);

            assert_eq!(request.contradiction(), None, "{docker}, {host_docker}");
            assert_eq!(request.into_command().unwrap().engine_access, expected);
        }
    }

    #[test]
    fn says_when_its_two_ways_of_asking_for_docker_disagree() {
        for (docker, host_docker) in [("own", true), ("none", true), ("HOST", false)] {
            let mut body = minimal();
            body["docker"] = json!(docker);
            body["host_docker"] = json!(host_docker);

            let contradiction = request(body).contradiction().unwrap();

            assert_eq!(
                contradiction,
                format!(
                    "`docker` is `{docker}` and `host_docker` is `{host_docker}`, which do not say the same: leave `host_docker` out, or have it agree"
                )
            );
        }
    }

    #[test]
    fn refuses_a_field_it_does_not_know() {
        let mut body = minimal();
        body["ephemeral"] = json!(true);

        assert!(serde_json::from_value::<CreateRunnerRequest>(body).is_err());
    }

    #[test]
    fn reads_no_criteria_from_an_empty_query() {
        assert_eq!(
            ListQuery::default().into_filter().unwrap(),
            RunnerFilter::any()
        );
        assert_eq!(
            query(json!({ "owner": "", "status": "  " }))
                .into_filter()
                .unwrap(),
            RunnerFilter::any()
        );
    }

    #[test]
    fn reads_every_criterion_a_query_can_give() {
        let filter = query(json!({
            "forge": "github",
            "owner": "otsobide",
            "repository": "mindweaver",
            "scope": "repository",
            "status": "running",
            "label": "gpu",
            "q": "build",
        }))
        .into_filter()
        .unwrap();

        let expected = RunnerFilter::any()
            .with_forge(Forge::GitHub)
            .with_owner(OwnerName::new("otsobide").unwrap())
            .with_repository(RepositoryName::new("mindweaver").unwrap())
            .with_kind(ScopeKind::Repository)
            .with_status(RunnerStatus::Running)
            .with_label(RunnerLabel::new("gpu").unwrap())
            .with_search("build");
        assert_eq!(filter, expected);
    }

    #[test]
    fn refuses_a_criterion_no_runner_could_meet() {
        let error = query(json!({ "status": "online" }))
            .into_filter()
            .unwrap_err();

        assert_eq!(error.field(), "status");
    }

    #[test]
    fn answers_a_runner_with_everything_a_panel_shows_of_it() {
        let definition = RunnerDefinition::new(
            "67e55044-10b1-426f-9247-bb680e5fe0c8"
                .parse::<RunnerId>()
                .unwrap(),
            Forge::GitHub,
            RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
            RunnerName::new("builder").unwrap(),
            RunnerLabels::parse_comma_separated("gpu,large").unwrap(),
            RunnerLifecycle::Ephemeral,
        )
        .with_gpu_access(GpuAccess::Host);
        let runner = Runner::new(
            definition,
            ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
            RunnerStatus::Exited,
            UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
        )
        .with_exit_code(1);

        let answered = serde_json::to_value(RunnerResponse::from(&runner)).unwrap();

        assert_eq!(
            answered,
            json!({
                "id": "67e55044-10b1-426f-9247-bb680e5fe0c8",
                "forge": "github",
                "url": "https://github.com/otsobide/mindweaver",
                "owner": "otsobide",
                "repository": "mindweaver",
                "scope": "repository",
                "name": "builder",
                "labels": ["gpu", "large"],
                "lifecycle": "ephemeral",
                "cpus": null,
                "memory": null,
                "host_docker": false,
                "host_gpu": true,
                "image": "ghcr.io/actions/actions-runner:latest",
                "status": "exited",
                "exit_code": 1,
                "registration_failed": false,
                "created_at": 1_700_000_000,
                "busy": false,
                "job": null,
                "replace": false,
                "github": null,
                "docker": "none",
            })
        );
    }

    #[test]
    fn answers_whether_a_runner_is_running_a_job_and_which_when_it_is_named() {
        let running = || {
            Runner::new(
                RunnerDefinition::new(
                    RunnerId::generate(),
                    Forge::GitHub,
                    RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
                    RunnerName::new("builder").unwrap(),
                    RunnerLabels::default(),
                    RunnerLifecycle::Persistent,
                ),
                ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
                RunnerStatus::Running,
                UNIX_EPOCH,
            )
        };
        let answer = |runner: &Runner| serde_json::to_value(RunnerResponse::from(runner)).unwrap();

        let named = answer(
            &running().with_job(swarm_domain::JobName::new("test (ubuntu-24.04, 22)").unwrap()),
        );
        let unnamed = answer(&running().with_unnamed_job());
        let waiting = answer(&running());

        assert_eq!(
            (&named["busy"], &named["job"]),
            (&json!(true), &json!("test (ubuntu-24.04, 22)"))
        );
        assert_eq!(
            (&unnamed["busy"], &unnamed["job"]),
            (&json!(true), &Value::Null)
        );
        assert_eq!(
            (&waiting["busy"], &waiting["job"]),
            (&json!(false), &Value::Null)
        );
    }

    #[test]
    fn answers_that_a_runner_is_replaced_and_what_its_forge_says_of_it() {
        let definition = RunnerDefinition::new(
            RunnerId::generate(),
            Forge::GitHub,
            RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
            RunnerName::new("pool-1").unwrap(),
            RunnerLabels::default(),
            RunnerLifecycle::Ephemeral,
        )
        .with_replacement(Replacement::AfterEachJob);
        let runner = Runner::new(
            definition,
            ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
            RunnerStatus::Running,
            UNIX_EPOCH,
        );
        let answered = |view| {
            serde_json::to_value(RunnerResponse::from(&runner).seen_by_its_forge(view)).unwrap()
        };

        let busy = answered(Some(ForgeView {
            status: swarm_application::ForgeStatus::Online,
            busy: true,
        }));
        let gone = answered(Some(ForgeView {
            status: swarm_application::ForgeStatus::Unregistered,
            busy: false,
        }));

        assert_eq!(busy["replace"], true);
        assert_eq!(busy["github"], json!({ "status": "online", "busy": true }));
        assert_eq!(
            gone["github"],
            json!({ "status": "unregistered", "busy": false })
        );
        assert_eq!(answered(None)["github"], Value::Null);
    }

    #[test]
    fn answers_which_docker_a_runners_jobs_are_given_both_ways() {
        for (access, docker, host_docker) in [
            (EngineAccess::Isolated, "none", false),
            (EngineAccess::Host, "host", true),
            (EngineAccess::Own, "own", false),
        ] {
            let definition = RunnerDefinition::new(
                RunnerId::generate(),
                Forge::GitHub,
                RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
                RunnerName::new("builder").unwrap(),
                RunnerLabels::default(),
                RunnerLifecycle::Persistent,
            )
            .with_engine_access(access);
            let runner = Runner::new(
                definition,
                ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
                RunnerStatus::Running,
                UNIX_EPOCH,
            );

            let answered = serde_json::to_value(RunnerResponse::from(&runner)).unwrap();

            assert_eq!(answered["docker"], docker);
            assert_eq!(answered["host_docker"], host_docker, "{docker}");
        }
    }

    #[test]
    fn says_when_a_runner_stopped_because_it_could_not_register() {
        let definition = RunnerDefinition::new(
            RunnerId::generate(),
            Forge::GitHub,
            RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
            RunnerName::new("builder").unwrap(),
            RunnerLabels::default(),
            RunnerLifecycle::Persistent,
        );
        let runner = Runner::new(
            definition,
            ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
            RunnerStatus::Exited,
            UNIX_EPOCH,
        )
        .with_exit_code(Runner::UNREGISTERED_EXIT_CODE);

        let answered = serde_json::to_value(RunnerResponse::from(&runner)).unwrap();

        assert_eq!(answered["exit_code"], 78);
        assert_eq!(answered["registration_failed"], true);
    }

    #[test]
    fn reads_how_many_log_lines_to_answer() {
        let query = |body: Value| serde_json::from_value::<LogsQuery>(body).unwrap();

        assert_eq!(query(json!({})).into_tail().unwrap(), LogTail::default());
        assert_eq!(
            query(json!({ "lines": " " })).into_tail().unwrap(),
            LogTail::default()
        );
        assert_eq!(
            query(json!({ "lines": "50" })).into_tail().unwrap().lines(),
            50
        );
        assert_eq!(
            query(json!({ "lines": "all" }))
                .into_tail()
                .unwrap_err()
                .field(),
            "lines"
        );
    }

    #[test]
    fn answers_log_lines_with_the_output_each_went_to_and_when_it_was_logged() {
        let time = swarm_domain::LogTime::parse("2026-11-10T08:07:20.123456789+01:00").unwrap();
        let lines = [
            LogLine::new(swarm_domain::LogStream::Out, "Listening for Jobs").with_time(time),
            LogLine::new(swarm_domain::LogStream::Err, "Http response code: NotFound"),
        ];

        let answered = serde_json::to_value(LogsResponse::from(&lines[..])).unwrap();

        assert_eq!(
            answered,
            json!({ "lines": [
                {
                    "stream": "stdout",
                    "text": "Listening for Jobs",
                    "time": "2026-11-10T07:07:20.123Z",
                },
                { "stream": "stderr", "text": "Http response code: NotFound", "time": null },
            ] })
        );
    }

    #[test]
    fn reads_where_to_begin_following_a_log() {
        let query = |body: Value| serde_json::from_value::<FollowQuery>(body).unwrap();

        let (tail, after) = query(json!({})).into_parts().unwrap();
        assert_eq!((tail, after), (LogTail::default(), None));
        let (tail, after) = query(json!({
            "lines": "1000",
            "after": "2026-11-10T07:07:20.123456789Z/2",
        }))
        .into_parts()
        .unwrap();
        assert_eq!(tail.lines(), 1000);
        assert_eq!(
            after.unwrap().to_string(),
            "2026-11-10T07:07:20.123456789Z/2"
        );
        assert_eq!(
            query(json!({ "after": "yesterday" }))
                .into_parts()
                .unwrap_err()
                .field(),
            "after"
        );
        assert!(serde_json::from_value::<FollowQuery>(json!({ "follow": "yes" })).is_err());
    }

    #[test]
    fn answers_a_runners_limits_as_they_are_written() {
        let definition = RunnerDefinition::new(
            RunnerId::generate(),
            Forge::GitHub,
            RunnerScope::parse_url("https://github.com/otsobide").unwrap(),
            RunnerName::new("builder").unwrap(),
            RunnerLabels::default(),
            RunnerLifecycle::Persistent,
        )
        .with_limits(RunnerLimits::new(
            Some(CpuLimit::parse("0.50").unwrap()),
            Some(MemoryLimit::parse("4096m").unwrap()),
        ));
        let runner = Runner::new(
            definition,
            ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
            RunnerStatus::Running,
            UNIX_EPOCH,
        );

        let answered = serde_json::to_value(RunnerResponse::from(&runner)).unwrap();

        assert_eq!(answered["cpus"], json!("0.5"));
        assert_eq!(answered["memory"], json!("4g"));
    }

    fn image(present: bool, pull: Option<ImagePull>) -> Value {
        let state = ImageState {
            key: "github-official".to_owned(),
            forge: Forge::GitHub,
            image: ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
            description: "GitHub's official runner image".to_owned(),
            present,
            pull,
        };
        serde_json::to_value(ImageResponse::from(&state)).unwrap()
    }

    #[test]
    fn answers_an_image_with_whether_the_engine_has_it() {
        assert_eq!(
            image(true, None),
            json!({
                "key": "github-official",
                "forge": "github",
                "image": "ghcr.io/actions/actions-runner:latest",
                "description": "GitHub's official runner image",
                "present": true,
                "pull": null,
            })
        );
        assert_eq!(image(false, None)["present"], false);
    }

    #[test]
    fn answers_how_far_along_the_pull_of_an_image_is_once_that_is_known() {
        let pulling = |progress| image(false, Some(ImagePull::Pulling(progress)))["pull"].clone();

        assert_eq!(
            pulling(PullProgress::UNKNOWN),
            json!({ "status": "pulling", "progress": null })
        );
        assert_eq!(
            pulling(PullProgress::percent(42)),
            json!({ "status": "pulling", "progress": 42 })
        );
    }

    #[test]
    fn answers_why_the_last_pull_of_an_image_failed() {
        let failed =
            ImagePull::Failed("the image nope:never could not be pulled: denied".to_owned());

        assert_eq!(
            image(true, Some(failed))["pull"],
            json!({
                "status": "failed",
                "error": "the image nope:never could not be pulled: denied",
            })
        );
    }
}
