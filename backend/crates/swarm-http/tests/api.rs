//! The API end to end: requests through the router, the application
//! behind it with the official GitHub image's adapter, and the in-memory
//! runtime standing in for a container engine.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use serde_json::{Value, json};
use swarm_application::ports::{
    LaunchSpec, LogLines, LogRead, PullProgress, RunnerImage, RunnerRuntime, RuntimeError,
};
use swarm_application::{RunnerImages, RunnerService};
use swarm_domain::{
    ImageReference, LogLine, LogStream, LogTail, Runner, RunnerDefinition, RunnerId,
};
use swarm_github::GitHubOfficialImage;
use swarm_http::AllowedHosts;
use swarm_memory::InMemoryRuntime;
use tower::ServiceExt;

const TOKEN: &str = "AESOHC2SEXAMPLETOKEN";

struct Panel {
    router: Router,
    runtime: Arc<InMemoryRuntime>,
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

fn panel() -> Panel {
    let runtime = Arc::new(InMemoryRuntime::new());
    Panel {
        router: router(runtime.clone()),
        runtime,
    }
}

/// The API, managing runners on `runtime`.
fn router(runtime: Arc<dyn RunnerRuntime>) -> Router {
    let images =
        RunnerImages::new([Arc::new(GitHubOfficialImage::default()) as Arc<dyn RunnerImage>]);
    let service = Arc::new(RunnerService::new(runtime, images));
    swarm_http::router(service, None, AllowedHosts::default(), None)
}

/// An engine that is down: whatever it is asked, it cannot be reached.
struct EngineDown;

fn down<T>() -> Result<T, RuntimeError> {
    Err(RuntimeError::Unreachable("no such socket".to_owned()))
}

#[async_trait]
impl RunnerRuntime for EngineDown {
    async fn ping(&self) -> Result<(), RuntimeError> {
        down()
    }

    async fn ensure_image(&self, _: &ImageReference) -> Result<(), RuntimeError> {
        down()
    }

    async fn launch(&self, _: &RunnerDefinition, _: &LaunchSpec) -> Result<Runner, RuntimeError> {
        down()
    }

    async fn list(&self) -> Result<Vec<Runner>, RuntimeError> {
        down()
    }

    async fn find(&self, _: RunnerId) -> Result<Option<Runner>, RuntimeError> {
        down()
    }

    async fn start(&self, _: RunnerId) -> Result<(), RuntimeError> {
        down()
    }

    async fn stop(&self, _: RunnerId) -> Result<(), RuntimeError> {
        down()
    }

    async fn remove(&self, _: RunnerId) -> Result<(), RuntimeError> {
        down()
    }

    async fn logs(&self, _: RunnerId, _: LogTail) -> Result<Vec<LogLine>, RuntimeError> {
        down()
    }

    async fn has_image(&self, _: &ImageReference) -> Result<bool, RuntimeError> {
        down()
    }

    async fn pull_image(
        &self,
        _: &ImageReference,
        _: &(dyn Fn(PullProgress) + Send + Sync),
    ) -> Result<(), RuntimeError> {
        down()
    }

    async fn stream_logs(&self, _: RunnerId, _: LogRead) -> Result<LogLines, RuntimeError> {
        down()
    }
}

/// An engine that keeps runners in memory, where nothing runs and nothing
/// is logged, and answers for the log of each what it is told to: the
/// lines in `log`, as GitHub's runner writes them, or, with none, that
/// the log cannot be read.
struct Logging {
    runners: InMemoryRuntime,
    log: Option<Vec<&'static str>>,
}

/// A panel whose runners have each written `log`.
fn panel_of_runners_that_logged(log: &[&'static str]) -> Panel {
    panel_logging(Some(log.to_vec()))
}

/// A panel on an engine that fails to read any runner's log.
fn panel_of_runners_whose_logs_cannot_be_read() -> Panel {
    panel_logging(None)
}

fn panel_logging(log: Option<Vec<&'static str>>) -> Panel {
    let runtime = Arc::new(Logging {
        runners: InMemoryRuntime::new(),
        log,
    });
    Panel {
        router: router(runtime),
        runtime: Arc::new(InMemoryRuntime::new()),
    }
}

#[async_trait]
impl RunnerRuntime for Logging {
    async fn ping(&self) -> Result<(), RuntimeError> {
        self.runners.ping().await
    }

    async fn ensure_image(&self, image: &ImageReference) -> Result<(), RuntimeError> {
        self.runners.ensure_image(image).await
    }

    async fn launch(
        &self,
        runner: &RunnerDefinition,
        spec: &LaunchSpec,
    ) -> Result<Runner, RuntimeError> {
        self.runners.launch(runner, spec).await
    }

    async fn list(&self) -> Result<Vec<Runner>, RuntimeError> {
        self.runners.list().await
    }

    async fn find(&self, id: RunnerId) -> Result<Option<Runner>, RuntimeError> {
        self.runners.find(id).await
    }

    async fn start(&self, id: RunnerId) -> Result<(), RuntimeError> {
        self.runners.start(id).await
    }

    async fn stop(&self, id: RunnerId) -> Result<(), RuntimeError> {
        self.runners.stop(id).await
    }

    async fn remove(&self, id: RunnerId) -> Result<(), RuntimeError> {
        self.runners.remove(id).await
    }

    async fn logs(&self, id: RunnerId, tail: LogTail) -> Result<Vec<LogLine>, RuntimeError> {
        self.runners.logs(id, tail).await?;
        let Some(log) = &self.log else {
            return Err(RuntimeError::Failed("the log is gone".to_owned()));
        };
        let from = log.len().saturating_sub(tail.lines() as usize);
        Ok(log[from..]
            .iter()
            .map(|line| LogLine::new(LogStream::Out, *line))
            .collect())
    }

    async fn has_image(&self, image: &ImageReference) -> Result<bool, RuntimeError> {
        RunnerRuntime::has_image(&self.runners, image).await
    }

    async fn pull_image(
        &self,
        image: &ImageReference,
        progress: &(dyn Fn(PullProgress) + Send + Sync),
    ) -> Result<(), RuntimeError> {
        self.runners.pull_image(image, progress).await
    }

    async fn stream_logs(&self, id: RunnerId, read: LogRead) -> Result<LogLines, RuntimeError> {
        self.runners.stream_logs(id, read).await
    }
}

impl Panel {
    async fn send(&self, method: Method, uri: &str, body: Option<Value>) -> Answer {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "localhost:8080");
        let request = match body {
            Some(body) => request
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string())),
            None => request.body(Body::empty()),
        }
        .unwrap();

        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()))
        };
        Answer {
            status,
            headers,
            body,
        }
    }

    async fn get(&self, uri: &str) -> Answer {
        self.send(Method::GET, uri, None).await
    }

    async fn post(&self, uri: &str, body: Option<Value>) -> Answer {
        self.send(Method::POST, uri, body).await
    }

    async fn delete(&self, uri: &str) -> Answer {
        self.send(Method::DELETE, uri, None).await
    }

    /// Creates a runner, which must succeed, and answers it.
    async fn created(&self, url: &str, name: &str) -> Value {
        let answer = self.post("/api/runners", Some(runner(url, name))).await;
        assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.body);
        answer.body
    }
}

fn runner(url: &str, name: &str) -> Value {
    json!({ "url": url, "name": name, "token": TOKEN, "labels": ["gpu"] })
}

fn names(runners: &Value) -> Vec<&str> {
    let mut names: Vec<&str> = runners
        .as_array()
        .unwrap()
        .iter()
        .map(|runner| runner["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    names
}

#[tokio::test]
async fn says_it_is_up() {
    let answer = panel().get("/api/health").await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.body, json!({ "status": "ok" }));
}

#[tokio::test]
async fn says_it_is_not_up_when_it_cannot_reach_its_engine() {
    let panel = Panel {
        router: router(Arc::new(EngineDown)),
        runtime: Arc::new(InMemoryRuntime::new()),
    };

    let answer = panel.get("/api/health").await;

    assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        answer.body,
        json!({ "error": "the container engine cannot be reached: no such socket" })
    );
}

#[tokio::test]
async fn lists_the_images_runners_can_be_created_from() {
    let answer = panel().get("/api/images").await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.body[0]["key"], "github-official");
    assert_eq!(answer.body[0]["forge"], "github");
    assert_eq!(
        answer.body[0]["image"],
        "ghcr.io/actions/actions-runner:latest"
    );
}

#[tokio::test]
async fn creates_a_runner_running_after_pulling_its_image() {
    let panel = panel();

    let answer = panel
        .post(
            "/api/runners",
            Some(runner("https://github.com/otsobide/mindweaver", "builder")),
        )
        .await;

    assert_eq!(answer.status, StatusCode::CREATED);
    let id = answer.body["id"].as_str().unwrap();
    assert_eq!(
        answer.headers[header::LOCATION],
        format!("/api/runners/{id}")
    );
    assert_eq!(answer.body["name"], "builder");
    assert_eq!(answer.body["owner"], "otsobide");
    assert_eq!(answer.body["repository"], "mindweaver");
    assert_eq!(answer.body["labels"], json!(["gpu"]));
    assert_eq!(answer.body["lifecycle"], "persistent");
    assert_eq!(answer.body["status"], "running");
    assert_eq!(answer.body["registration_failed"], false);
    assert!(
        panel
            .runtime
            .has_image(&ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap())
    );
}

#[tokio::test]
async fn creates_a_runner_limited_as_it_is_asked_and_answers_its_limits() {
    let panel = panel();
    let mut body = runner("https://github.com/otsobide/mindweaver", "builder");
    body["cpus"] = json!(1.5);
    body["memory"] = json!("2048m");

    let answer = panel.post("/api/runners", Some(body)).await;
    let id = answer.body["id"].as_str().unwrap().to_owned();
    let shown = panel.get(&format!("/api/runners/{id}")).await;

    assert_eq!(answer.status, StatusCode::CREATED);
    assert_eq!(answer.body["cpus"], "1.5");
    assert_eq!(answer.body["memory"], "2g");
    assert_eq!(shown.body["cpus"], "1.5");
    assert_eq!(shown.body["memory"], "2g");
}

#[tokio::test]
async fn gives_a_runner_the_hosts_docker_only_when_asked() {
    let panel = panel();
    let mut asking = runner("https://github.com/otsobide/mindweaver", "given");
    asking["host_docker"] = json!(true);

    let given = panel.post("/api/runners", Some(asking)).await;
    let isolated = panel
        .created("https://github.com/otsobide/mindweaver", "isolated")
        .await;

    assert_eq!(given.status, StatusCode::CREATED);
    assert_eq!(given.body["host_docker"], true);
    assert_eq!(isolated["host_docker"], false);
}

#[tokio::test]
async fn gives_a_runner_the_docker_it_is_asked_and_answers_which() {
    let panel = panel();

    for (docker, host_docker) in [("none", false), ("host", true), ("own", false)] {
        let mut asking = runner("https://github.com/otsobide/mindweaver", docker);
        asking["docker"] = json!(docker);

        let given = panel.post("/api/runners", Some(asking)).await;
        let id = given.body["id"].as_str().unwrap().to_owned();
        let shown = panel.get(&format!("/api/runners/{id}")).await;

        assert_eq!(given.status, StatusCode::CREATED, "{docker}");
        assert_eq!(given.body["docker"], docker);
        assert_eq!(given.body["host_docker"], host_docker, "{docker}");
        assert_eq!(shown.body["docker"], docker);
    }
    let unasked = panel
        .created("https://github.com/otsobide/mindweaver", "unasked")
        .await;
    assert_eq!(unasked["docker"], "none");
}

#[tokio::test]
async fn answers_the_docker_asked_for_as_host_docker_too() {
    let panel = panel();
    let mut asking = runner("https://github.com/otsobide/mindweaver", "given");
    asking["host_docker"] = json!(true);

    let given = panel.post("/api/runners", Some(asking)).await;

    assert_eq!(given.status, StatusCode::CREATED);
    assert_eq!(given.body["docker"], "host");
}

#[tokio::test]
async fn refuses_a_docker_it_does_not_know_and_two_that_disagree() {
    let panel = panel();
    let mut unknown = runner("https://github.com/otsobide/mindweaver", "unknown");
    unknown["docker"] = json!("podman");
    let mut disagreeing = runner("https://github.com/otsobide/mindweaver", "disagreeing");
    disagreeing["docker"] = json!("own");
    disagreeing["host_docker"] = json!(true);

    let unknown = panel.post("/api/runners", Some(unknown)).await;
    let disagreeing = panel.post("/api/runners", Some(disagreeing)).await;

    assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(unknown.body["field"], "engine access");
    assert_eq!(
        unknown.body["error"],
        "invalid engine access: `podman` is not none, host or own"
    );
    assert_eq!(disagreeing.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        disagreeing.body["error"],
        "`docker` is `own` and `host_docker` is `true`, which do not say the same: leave `host_docker` out, or have it agree"
    );
    assert_eq!(panel.get("/api/runners").await.body, json!([]));
}

#[tokio::test]
async fn gives_a_runner_the_hosts_gpus_only_when_asked() {
    let panel = panel();
    let mut asking = runner("https://github.com/otsobide/mindweaver", "gpu");
    asking["host_gpu"] = json!(true);

    let given = panel.post("/api/runners", Some(asking)).await;
    let id = given.body["id"].as_str().unwrap().to_owned();
    let shown = panel.get(&format!("/api/runners/{id}")).await;
    let without = panel
        .created("https://github.com/otsobide/mindweaver", "cpu")
        .await;

    assert_eq!(given.status, StatusCode::CREATED);
    assert_eq!(given.body["host_gpu"], true);
    assert_eq!(shown.body["host_gpu"], true);
    assert_eq!(without["host_gpu"], false);
}

#[tokio::test]
async fn refuses_a_limit_naming_it() {
    for (field, value, refused) in [
        ("cpus", json!("0"), "CPU limit"),
        ("memory", json!("512"), "memory limit"),
    ] {
        let mut body = runner("https://github.com/otsobide/mindweaver", "builder");
        body[field] = value;

        let answer = panel().post("/api/runners", Some(body)).await;

        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
        assert_eq!(answer.body["field"], refused, "{field}");
    }
}

#[tokio::test]
async fn never_answers_the_token_a_runner_was_created_with() {
    let panel = panel();
    let created = panel
        .created("https://github.com/otsobide/mindweaver", "builder")
        .await;

    let listed = panel.get("/api/runners").await;

    assert!(!created.to_string().contains(TOKEN));
    assert!(!listed.body.to_string().contains(TOKEN));
}

#[tokio::test]
async fn refuses_a_runner_naming_the_field_to_blame() {
    let mut body = runner("https://github.com/otsobide/mindweaver", "builder");
    body["url"] = json!("github.com/otsobide/mindweaver");

    let answer = panel().post("/api/runners", Some(body)).await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer.body["field"], "URL");
}

#[tokio::test]
async fn refuses_an_image_it_does_not_have() {
    let mut body = runner("https://github.com/otsobide/mindweaver", "builder");
    body["image"] = json!("gitea-act-runner");

    let answer = panel().post("/api/runners", Some(body)).await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer.body["field"], "image");
}

#[tokio::test]
async fn refuses_a_body_that_is_not_a_runners() {
    let panel = panel();
    let mut unknown_field = runner("https://github.com/otsobide/mindweaver", "builder");
    unknown_field["ephemeral"] = json!(true);

    for body in [json!({ "name": "builder" }), unknown_field, json!([1, 2])] {
        let answer = panel.post("/api/runners", Some(body)).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST);
        assert!(answer.body["error"].is_string());
    }
}

#[tokio::test]
async fn refuses_a_name_another_runner_goes_by_in_the_scope() {
    let panel = panel();
    panel
        .created("https://github.com/otsobide/mindweaver", "builder")
        .await;

    let answer = panel
        .post(
            "/api/runners",
            Some(runner("https://github.com/otsobide/mindweaver", "Builder")),
        )
        .await;

    assert_eq!(answer.status, StatusCode::CONFLICT);
    assert_eq!(answer.body["field"], "runner name");
}

#[tokio::test]
async fn lists_runners_filtered_by_owner_repository_status_and_text() {
    let panel = panel();
    panel
        .created("https://github.com/otsobide/mindweaver", "builder")
        .await;
    panel.created("https://github.com/otsobide", "shared").await;
    let other = panel
        .created("https://github.com/someone/else", "deployer")
        .await;
    panel
        .post(
            &format!("/api/runners/{}/stop", other["id"].as_str().unwrap()),
            None,
        )
        .await;

    assert_eq!(
        names(&panel.get("/api/runners").await.body),
        ["builder", "deployer", "shared"]
    );
    assert_eq!(
        names(&panel.get("/api/runners?owner=otsobide").await.body),
        ["builder", "shared"]
    );
    assert_eq!(
        names(&panel.get("/api/runners?repository=mindweaver").await.body),
        ["builder"]
    );
    assert_eq!(
        names(&panel.get("/api/runners?scope=owner").await.body),
        ["shared"]
    );
    assert_eq!(
        names(&panel.get("/api/runners?status=exited").await.body),
        ["deployer"]
    );
    assert_eq!(
        names(&panel.get("/api/runners?q=deploy").await.body),
        ["deployer"]
    );
    assert_eq!(
        names(&panel.get("/api/runners?label=GPU&owner=someone").await.body),
        ["deployer"]
    );
    assert_eq!(
        names(&panel.get("/api/runners?owner=&status=").await.body).len(),
        3
    );
}

#[tokio::test]
async fn refuses_a_filter_no_runner_could_meet_or_does_not_know() {
    let panel = panel();

    let invalid = panel.get("/api/runners?status=online").await;
    let unknown = panel.get("/api/runners?colour=blue").await;

    assert_eq!(invalid.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(invalid.body["field"], "status");
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn answers_a_runner_by_its_id() {
    let panel = panel();
    let created = panel
        .created("https://github.com/otsobide/mindweaver", "builder")
        .await;

    let answer = panel
        .get(&format!("/api/runners/{}", created["id"].as_str().unwrap()))
        .await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.body, created);
}

#[tokio::test]
async fn answers_not_found_for_an_id_naming_no_runner() {
    let panel = panel();

    for uri in [
        "/api/runners/67e55044-10b1-426f-9247-bb680e5fe0c8",
        "/api/runners/not-an-id",
    ] {
        let answer = panel.get(uri).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{uri}");
        assert!(
            answer.body["error"]
                .as_str()
                .unwrap()
                .starts_with("there is no runner")
        );
    }
}

#[tokio::test]
async fn stops_and_starts_a_runner() {
    let panel = panel();
    let created = panel
        .created("https://github.com/otsobide/mindweaver", "builder")
        .await;
    let id = created["id"].as_str().unwrap();

    let stopped = panel.post(&format!("/api/runners/{id}/stop"), None).await;
    let started = panel.post(&format!("/api/runners/{id}/start"), None).await;

    assert_eq!(stopped.status, StatusCode::OK);
    assert_eq!(stopped.body["status"], "exited");
    assert_eq!(stopped.body["exit_code"], 0);
    assert_eq!(started.body["status"], "running");
    assert_eq!(started.body["exit_code"], Value::Null);
}

#[tokio::test]
async fn deletes_a_runner() {
    let panel = panel();
    let created = panel
        .created("https://github.com/otsobide/mindweaver", "builder")
        .await;
    let uri = format!("/api/runners/{}", created["id"].as_str().unwrap());

    let deleted = panel.delete(&uri).await;

    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_eq!(panel.get(&uri).await.status, StatusCode::NOT_FOUND);
    assert_eq!(panel.delete(&uri).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn answers_a_runners_log_and_refuses_to_read_too_much_of_it() {
    let panel = panel();
    let created = panel
        .created("https://github.com/otsobide/mindweaver", "builder")
        .await;
    let id = created["id"].as_str().unwrap();

    let read = panel.get(&format!("/api/runners/{id}/logs?lines=10")).await;
    let too_much = panel
        .get(&format!("/api/runners/{id}/logs?lines=9999"))
        .await;
    let unknown = panel
        .get("/api/runners/00000000-0000-4000-8000-000000000000/logs")
        .await;

    // Runners kept in memory run nothing, and so log nothing.
    assert_eq!(read.status, StatusCode::OK);
    assert_eq!(read.body, json!({ "lines": [] }));
    assert_eq!(too_much.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(too_much.body["field"], "lines");
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn answers_the_job_a_runner_says_it_is_running() {
    let panel = panel_of_runners_that_logged(&[
        "√ Connected to GitHub",
        "Current runner version: '2.338.2'",
        "2026-11-10 07:07:20Z: Listening for Jobs",
        "2026-11-10 07:09:02Z: Running job: test (ubuntu-24.04, 22)",
    ]);
    let created = panel
        .created("https://github.com/otsobide/mindweaver", "builder")
        .await;
    let uri = format!("/api/runners/{}", created["id"].as_str().unwrap());

    let listed = panel.get("/api/runners").await;
    let shown = panel.get(&uri).await;
    let stopped = panel.post(&format!("{uri}/stop"), None).await;
    let started = panel.post(&format!("{uri}/start"), None).await;

    assert_eq!(listed.body[0]["busy"], true);
    assert_eq!(listed.body[0]["job"], "test (ubuntu-24.04, 22)");
    assert_eq!(shown.body["busy"], true);
    assert_eq!(shown.body["job"], "test (ubuntu-24.04, 22)");
    assert_eq!(stopped.body["busy"], false);
    assert_eq!(stopped.body["job"], Value::Null);
    assert_eq!(started.body["busy"], true);
    assert_eq!(started.body["job"], "test (ubuntu-24.04, 22)");
}

#[tokio::test]
async fn answers_a_runner_seen_at_a_job_it_named_out_of_sight_as_busy_without_a_job() {
    // A runner that prints its diagnostic log, as GitHub's image has it
    // do: the worker's lines, and none in sight that names the job.
    let panel = panel_of_runners_that_logged(&[
        "[WORKER 2026-11-10 07:09:12Z INFO HostContext] Well known directory 'Work': '/home/runner/_work'",
        "[RUNNER 2026-11-10 07:10:02Z INFO JobDispatcher] Successfully renew job 4f0c, job is valid till 11/10/2026 07:20:02",
        "[WORKER 2026-11-10 07:10:12Z INFO HostContext] Well known directory 'Work': '/home/runner/_work'",
    ]);
    panel
        .created("https://github.com/otsobide/mindweaver", "builder")
        .await;

    let listed = panel.get("/api/runners").await;

    assert_eq!(listed.body[0]["busy"], true);
    assert_eq!(listed.body[0]["job"], Value::Null);
}

#[tokio::test]
async fn answers_no_job_for_a_runner_that_says_it_is_done_with_its_last_or_says_nothing() {
    let done = panel_of_runners_that_logged(&[
        "2026-11-10 07:07:20Z: Listening for Jobs",
        "2026-11-10 07:09:02Z: Running job: build",
        "2026-11-10 07:11:47Z: Job build completed with result: Succeeded",
    ]);
    let silent = panel();

    for panel in [done, silent] {
        let created = panel
            .created("https://github.com/otsobide/mindweaver", "builder")
            .await;
        let listed = panel.get("/api/runners").await;

        assert_eq!(created["busy"], false);
        assert_eq!(created["job"], Value::Null);
        assert_eq!(listed.body[0]["busy"], false);
        assert_eq!(listed.body[0]["job"], Value::Null);
    }
}

#[tokio::test]
async fn lists_the_runners_though_their_logs_cannot_be_read() {
    let panel = panel_of_runners_whose_logs_cannot_be_read();
    panel
        .created("https://github.com/otsobide/mindweaver", "builder")
        .await;

    let listed = panel.get("/api/runners").await;

    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(listed.body[0]["name"], "builder");
    assert_eq!(listed.body[0]["busy"], false);
    assert_eq!(listed.body[0]["job"], Value::Null);
}

#[tokio::test]
async fn answers_an_endpoint_it_does_not_have_in_json() {
    let answer = panel().get("/api/nothing-here").await;

    assert_eq!(answer.status, StatusCode::NOT_FOUND);
    assert_eq!(answer.body, json!({ "error": "there is no such endpoint" }));
}

/// An engine like the one kept in memory, but whose pulls take their
/// time: each stops 40 hundredths of the way for as long as pulls are
/// held, and then ends as its registry will have it, with the image or
/// refused. It counts the pulls it was asked for.
#[derive(Default)]
struct SlowPulls {
    engine: InMemoryRuntime,
    held: AtomicBool,
    refused: bool,
    pulls: AtomicUsize,
}

impl SlowPulls {
    fn held() -> Arc<Self> {
        Arc::new(Self {
            held: AtomicBool::new(true),
            ..Self::default()
        })
    }

    fn refused() -> Arc<Self> {
        Arc::new(Self {
            refused: true,
            ..Self::default()
        })
    }

    fn release(&self) {
        self.held.store(false, Ordering::SeqCst);
    }

    fn pulls(&self) -> usize {
        self.pulls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl RunnerRuntime for SlowPulls {
    async fn ping(&self) -> Result<(), RuntimeError> {
        self.engine.ping().await
    }

    async fn ensure_image(&self, image: &ImageReference) -> Result<(), RuntimeError> {
        if !self.engine.has_image(image) {
            self.pull_image(image, &|_| {}).await?;
        }
        Ok(())
    }

    async fn launch(
        &self,
        runner: &RunnerDefinition,
        spec: &LaunchSpec,
    ) -> Result<Runner, RuntimeError> {
        self.engine.launch(runner, spec).await
    }

    async fn list(&self) -> Result<Vec<Runner>, RuntimeError> {
        self.engine.list().await
    }

    async fn find(&self, id: RunnerId) -> Result<Option<Runner>, RuntimeError> {
        self.engine.find(id).await
    }

    async fn start(&self, id: RunnerId) -> Result<(), RuntimeError> {
        self.engine.start(id).await
    }

    async fn stop(&self, id: RunnerId) -> Result<(), RuntimeError> {
        self.engine.stop(id).await
    }

    async fn remove(&self, id: RunnerId) -> Result<(), RuntimeError> {
        self.engine.remove(id).await
    }

    async fn logs(&self, id: RunnerId, tail: LogTail) -> Result<Vec<LogLine>, RuntimeError> {
        self.engine.logs(id, tail).await
    }

    async fn has_image(&self, image: &ImageReference) -> Result<bool, RuntimeError> {
        Ok(self.engine.has_image(image))
    }

    async fn pull_image(
        &self,
        image: &ImageReference,
        progress: &(dyn Fn(PullProgress) + Send + Sync),
    ) -> Result<(), RuntimeError> {
        self.pulls.fetch_add(1, Ordering::SeqCst);
        progress(PullProgress::percent(40));
        while self.held.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        if self.refused {
            return Err(RuntimeError::ImageUnavailable {
                image: image.clone(),
                reason: "denied".to_owned(),
            });
        }
        self.engine.pull_image(image, progress).await
    }

    async fn stream_logs(&self, id: RunnerId, read: LogRead) -> Result<LogLines, RuntimeError> {
        self.engine.stream_logs(id, read).await
    }
}

/// The API over an engine whose pulls take their time.
fn panel_on(engine: &Arc<SlowPulls>) -> Panel {
    Panel {
        router: router(engine.clone()),
        runtime: Arc::new(InMemoryRuntime::new()),
    }
}

impl Panel {
    /// Asks for the image until `seen` is true of it: its pull goes on
    /// apart from any request, and is seen only by asking again.
    async fn image_once(&self, seen: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..500 {
            let image = self.get("/api/images").await.body[0].clone();
            if seen(&image) {
                return image;
            }
            tokio::task::yield_now().await;
        }
        panic!("the image never came to be as it was expected to");
    }
}

#[tokio::test]
async fn answers_whether_the_engine_has_each_image() {
    let panel = panel();

    let before = panel.get("/api/images").await;
    panel
        .created("https://github.com/otsobide/mindweaver", "builder")
        .await;
    let after = panel.get("/api/images").await;

    assert_eq!(before.status, StatusCode::OK);
    assert_eq!(before.body[0]["present"], false);
    assert_eq!(before.body[0]["pull"], Value::Null);
    assert_eq!(after.body[0]["present"], true);
    assert_eq!(after.body[0]["pull"], Value::Null);
}

#[tokio::test]
async fn pulls_an_image_when_asked_answering_at_once_while_the_pull_goes_on() {
    let engine = SlowPulls::held();
    let panel = panel_on(&engine);

    let asked = panel.post("/api/images/github-official/pull", None).await;
    let half_way = panel
        .image_once(|image| image["pull"]["progress"] == 40)
        .await;
    engine.release();
    let pulled = panel.image_once(|image| image["pull"].is_null()).await;

    assert_eq!(asked.status, StatusCode::ACCEPTED);
    assert_eq!(asked.body["key"], "github-official");
    assert_eq!(asked.body["image"], "ghcr.io/actions/actions-runner:latest");
    assert_eq!(asked.body["present"], false);
    assert_eq!(
        asked.body["pull"],
        json!({ "status": "pulling", "progress": null })
    );
    assert_eq!(half_way["present"], false);
    assert_eq!(pulled["present"], true);
}

#[tokio::test]
async fn joins_a_pull_under_way_when_asked_for_the_same_image_again() {
    let engine = SlowPulls::held();
    let panel = panel_on(&engine);
    panel.post("/api/images/github-official/pull", None).await;
    panel
        .image_once(|image| image["pull"]["progress"] == 40)
        .await;

    let again = panel.post("/api/images/github-official/pull", None).await;
    engine.release();
    panel.image_once(|image| image["pull"].is_null()).await;

    assert_eq!(again.status, StatusCode::ACCEPTED);
    assert_eq!(
        again.body["pull"],
        json!({ "status": "pulling", "progress": 40 })
    );
    assert_eq!(engine.pulls(), 1);
}

#[tokio::test]
async fn pulls_again_an_image_the_engine_has() {
    let engine = Arc::new(SlowPulls::default());
    let panel = panel_on(&engine);
    panel.post("/api/images/github-official/pull", None).await;
    panel.image_once(|image| image["present"] == true).await;

    let again = panel.post("/api/images/github-official/pull", None).await;
    panel.image_once(|image| image["pull"].is_null()).await;

    assert_eq!(again.status, StatusCode::ACCEPTED);
    assert_eq!(again.body["present"], true);
    assert_eq!(again.body["pull"]["status"], "pulling");
    assert_eq!(engine.pulls(), 2);
}

#[tokio::test]
async fn answers_why_the_last_pull_of_an_image_failed() {
    let engine = SlowPulls::refused();
    let panel = panel_on(&engine);

    let asked = panel.post("/api/images/github-official/pull", None).await;
    let failed = panel
        .image_once(|image| image["pull"]["status"] == "failed")
        .await;

    assert_eq!(asked.status, StatusCode::ACCEPTED);
    assert_eq!(failed["present"], false);
    assert_eq!(
        failed["pull"],
        json!({
            "status": "failed",
            "error": "the image ghcr.io/actions/actions-runner:latest could not be pulled: denied",
        })
    );
}

#[tokio::test]
async fn answers_not_found_for_the_pull_of_an_image_it_does_not_have() {
    let panel = panel();

    let answer = panel.post("/api/images/gitea-act-runner/pull", None).await;

    assert_eq!(answer.status, StatusCode::NOT_FOUND);
    assert_eq!(
        answer.body,
        json!({ "error": "there is no runner image `gitea-act-runner`" })
    );
}

#[tokio::test]
async fn cannot_say_what_images_an_engine_out_of_reach_has_nor_pull_one() {
    let panel = Panel {
        router: router(Arc::new(EngineDown)),
        runtime: Arc::new(InMemoryRuntime::new()),
    };

    let listed = panel.get("/api/images").await;
    let pulled = panel.post("/api/images/github-official/pull", None).await;

    assert_eq!(listed.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(pulled.status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn creates_a_runner_once_the_pull_of_its_image_under_way_has_ended() {
    let engine = SlowPulls::held();
    let panel = panel_on(&engine);
    panel.post("/api/images/github-official/pull", None).await;

    let (created, ()) = tokio::join!(
        panel.post(
            "/api/runners",
            Some(runner("https://github.com/otsobide/mindweaver", "builder")),
        ),
        async {
            panel
                .image_once(|image| image["pull"]["progress"] == 40)
                .await;
            assert_eq!(panel.get("/api/runners").await.body, json!([]));
            engine.release();
        },
    );

    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(engine.pulls(), 1);
}
