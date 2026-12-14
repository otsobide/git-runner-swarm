//! A runner's log through the router: followed as server-sent events,
//! read as they arrive, and downloaded whole, with a runtime whose runner
//! logs what a test has it log, when the test has it log it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{Body, BodyDataStream};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::{Extension, Router};
use futures_util::stream::{self, StreamExt};
use serde_json::Value;
use swarm_application::ports::{
    LaunchSpec, LogLines, LogRead, PullProgress, RestartPolicy, RunnerRuntime, RuntimeError,
};
use swarm_application::{RunnerImages, RunnerService};
use swarm_domain::{
    Forge, ImageReference, LogLine, LogStream, LogTail, LogTime, Runner, RunnerDefinition,
    RunnerId, RunnerLabels, RunnerLifecycle, RunnerName, RunnerScope,
};
use swarm_http::{AllowedHosts, Shutdown};
use swarm_memory::InMemoryRuntime;
use tokio::sync::{mpsc, oneshot};
use tower::ServiceExt;

/// Runners kept in memory, one of which has logged `logged`, and, while
/// its log is followed, logs what a test sends `live` as it sends it,
/// until the test drops its end, as the runner stopping.
struct Logging {
    memory: InMemoryRuntime,
    logged: Vec<LogLine>,
    live: Mutex<Option<mpsc::UnboundedReceiver<LogLine>>>,
    reads: Mutex<Vec<LogRead>>,
}

#[async_trait]
impl RunnerRuntime for Logging {
    async fn ping(&self) -> Result<(), RuntimeError> {
        self.memory.ping().await
    }

    async fn ensure_image(&self, image: &ImageReference) -> Result<(), RuntimeError> {
        self.memory.ensure_image(image).await
    }

    async fn launch(
        &self,
        runner: &RunnerDefinition,
        spec: &LaunchSpec,
    ) -> Result<Runner, RuntimeError> {
        self.memory.launch(runner, spec).await
    }

    async fn list(&self) -> Result<Vec<Runner>, RuntimeError> {
        self.memory.list().await
    }

    async fn find(&self, id: RunnerId) -> Result<Option<Runner>, RuntimeError> {
        self.memory.find(id).await
    }

    async fn start(&self, id: RunnerId) -> Result<(), RuntimeError> {
        self.memory.start(id).await
    }

    async fn stop(&self, id: RunnerId) -> Result<(), RuntimeError> {
        self.memory.stop(id).await
    }

    async fn remove(&self, id: RunnerId) -> Result<(), RuntimeError> {
        self.memory.remove(id).await
    }

    async fn logs(&self, id: RunnerId, tail: LogTail) -> Result<Vec<LogLine>, RuntimeError> {
        self.memory.logs(id, tail).await
    }

    async fn stream_logs(&self, id: RunnerId, read: LogRead) -> Result<LogLines, RuntimeError> {
        self.memory
            .find(id)
            .await?
            .ok_or(RuntimeError::NotFound(id))?;
        self.reads.lock().unwrap().push(read);
        let from = read.tail.map_or(0, |tail| {
            self.logged.len().saturating_sub(tail.lines() as usize)
        });
        let logged: Vec<Result<LogLine, RuntimeError>> = self.logged[from..]
            .iter()
            .filter(|line| match (read.since, line.time()) {
                (Some(since), Some(time)) => time >= since,
                _ => true,
            })
            .cloned()
            .map(Ok)
            .collect();
        let live = match self.live.lock().unwrap().take() {
            Some(mut live) if read.follow => {
                stream::poll_fn(move |context| live.poll_recv(context))
                    .map(Ok)
                    .boxed()
            }
            _ => stream::empty().boxed(),
        };
        Ok(stream::iter(logged).chain(live).boxed())
    }

    async fn has_image(&self, image: &ImageReference) -> Result<bool, RuntimeError> {
        RunnerRuntime::has_image(&self.memory, image).await
    }

    async fn pull_image(
        &self,
        image: &ImageReference,
        progress: &(dyn Fn(PullProgress) + Send + Sync),
    ) -> Result<(), RuntimeError> {
        self.memory.pull_image(image, progress).await
    }
}

fn time(value: &str) -> LogTime {
    LogTime::parse(value).unwrap()
}

fn line(at: Option<&str>, text: &str) -> LogLine {
    let line = LogLine::new(LogStream::Out, text);
    match at {
        Some(at) => line.with_time(time(at)),
        None => line,
    }
}

struct Panel {
    router: Router,
    runtime: Arc<Logging>,
    id: RunnerId,
    /// What the runner logs next; dropped, the runner stops.
    live: Option<mpsc::UnboundedSender<LogLine>>,
}

/// A panel whose one runner has logged `logged`.
async fn panel(logged: Vec<LogLine>) -> Panel {
    let (live, receiving) = mpsc::unbounded_channel();
    let runtime = Arc::new(Logging {
        memory: InMemoryRuntime::new(),
        logged,
        live: Mutex::new(Some(receiving)),
        reads: Mutex::new(Vec::new()),
    });
    let definition = RunnerDefinition::new(
        RunnerId::generate(),
        Forge::GitHub,
        RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
        RunnerName::new("builder").unwrap(),
        RunnerLabels::default(),
        RunnerLifecycle::Persistent,
    );
    let spec = LaunchSpec {
        image: ImageReference::new("ghcr.io/actions/actions-runner:latest").unwrap(),
        command: Vec::new(),
        environment: Vec::new(),
        restart: RestartPolicy::UnlessStopped,
        own_engine: None,
    };
    runtime.launch(&definition, &spec).await.unwrap();
    let service = Arc::new(RunnerService::new(runtime.clone(), RunnerImages::default()));
    Panel {
        router: swarm_http::router(service, None, AllowedHosts::default(), None),
        runtime,
        id: definition.id(),
        live: Some(live),
    }
}

/// Three lines a runner logged, a second apart.
fn three_lines() -> Vec<LogLine> {
    vec![
        line(Some("2026-11-10T07:07:20.1Z"), "Connected to GitHub"),
        line(Some("2026-11-10T07:07:21.2Z"), "Listening for Jobs"),
        line(Some("2026-11-10T07:07:22.3Z"), "Running job: build"),
    ]
}

/// An answer whose body is read as it comes.
struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: BodyDataStream,
    read: String,
}

impl Answer {
    /// Reads on until what was read holds `text`, and answers all of it.
    async fn until(&mut self, text: &str) -> &str {
        while !self.read.contains(text) {
            let chunk = tokio::time::timeout(Duration::from_secs(5), self.body.next())
                .await
                .unwrap_or_else(|_| panic!("`{text}` never came; came: {}", self.read))
                .unwrap_or_else(|| panic!("the answer ended before `{text}`: {}", self.read))
                .unwrap();
            self.read.push_str(std::str::from_utf8(&chunk).unwrap());
        }
        &self.read
    }

    /// Reads on to the end of the answer, and answers all of it.
    async fn rest(&mut self) -> &str {
        while let Some(chunk) = tokio::time::timeout(Duration::from_secs(5), self.body.next())
            .await
            .unwrap_or_else(|_| panic!("the answer never ended: {}", self.read))
        {
            self.read
                .push_str(std::str::from_utf8(&chunk.unwrap()).unwrap());
        }
        &self.read
    }
}

async fn open(router: &Router, uri: &str, headers: &[(&str, &str)]) -> Answer {
    let mut request = Request::get(uri).header(header::HOST, "localhost:8080");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = router
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    Answer {
        status: response.status(),
        headers: response.headers().clone(),
        body: response.into_body().into_data_stream(),
        read: String::new(),
    }
}

/// The `data` of each `line` event in `events`, as JSON.
fn lines_in(events: &str) -> Vec<Value> {
    events
        .split("\n\n")
        .filter(|event| event.lines().any(|field| field == "event: line"))
        .map(|event| {
            let data = event
                .lines()
                .find_map(|field| field.strip_prefix("data: "))
                .unwrap();
            serde_json::from_str(data).unwrap()
        })
        .collect()
}

fn texts(events: &str) -> Vec<String> {
    lines_in(events)
        .iter()
        .map(|line| line["text"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn follows_a_runners_log_as_server_sent_events_each_line_as_it_comes() {
    let mut panel = panel(three_lines()).await;

    let mut answer = open(
        &panel.router,
        &format!("/api/runners/{}/logs/stream?lines=2", panel.id),
        &[],
    )
    .await;
    let read = answer.until("Running job: build").await.to_owned();

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.headers[header::CONTENT_TYPE], "text/event-stream");
    assert_eq!(answer.headers[header::CACHE_CONTROL], "no-cache");
    assert_eq!(answer.headers["x-accel-buffering"], "no");
    assert!(
        read.starts_with("event: ready\nretry: 2000\ndata: {}\n\n"),
        "{read}"
    );
    assert!(read.contains(
        "event: line\nid: 2026-11-10T07:07:21.200000000Z\n\
         data: {\"stream\":\"stdout\",\"text\":\"Listening for Jobs\",\"time\":\"2026-11-10T07:07:21.200Z\"}\n\n"
    ), "{read}");
    assert_eq!(texts(&read), ["Listening for Jobs", "Running job: build"]);
    assert_eq!(
        panel.runtime.reads.lock().unwrap()[0].tail.unwrap().lines(),
        2
    );

    let live = panel.live.as_ref().unwrap();
    live.send(line(Some("2026-11-10T07:07:23.4Z"), "Job build completed"))
        .unwrap();
    live.send(line(None, "Error grabbing logs")).unwrap();
    let read = answer.until("Error grabbing logs").await.to_owned();
    assert!(
        read.contains("id: 2026-11-10T07:07:23.400000000Z\n"),
        "{read}"
    );
    assert!(
        read.ends_with(
            "event: line\ndata: {\"stream\":\"stdout\",\"text\":\"Error grabbing logs\",\"time\":null}\n\n"
        ),
        "{read}"
    );

    panel.live = None;
    let read = answer.rest().await;
    assert!(
        read.ends_with("event: end\ndata: {\"reason\":\"stopped\"}\n\n"),
        "{read}"
    );
}

#[tokio::test]
async fn answers_the_latest_lines_of_a_stopped_runner_and_says_it_stopped() {
    let mut panel = panel(three_lines()).await;
    panel.live = None;
    panel
        .router
        .clone()
        .oneshot(
            Request::post(format!("/api/runners/{}/stop", panel.id))
                .header(header::HOST, "localhost")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    let mut answer = open(
        &panel.router,
        &format!("/api/runners/{}/logs/stream", panel.id),
        &[],
    )
    .await;
    let read = answer.rest().await.to_owned();

    assert_eq!(
        texts(&read),
        [
            "Connected to GitHub",
            "Listening for Jobs",
            "Running job: build"
        ]
    );
    assert!(read.starts_with("event: ready\n"), "{read}");
    assert!(
        read.ends_with("event: end\ndata: {\"reason\":\"stopped\"}\n\n"),
        "{read}"
    );
    assert_eq!(
        panel.runtime.reads.lock().unwrap()[0].tail,
        Some(LogTail::default())
    );
}

#[tokio::test]
async fn picks_up_after_where_the_client_got_to_given_by_its_last_event_or_in_the_query() {
    let mut panel = panel(three_lines()).await;
    panel.live = None;
    let uri = format!("/api/runners/{}/logs/stream", panel.id);

    let resumed = open(
        &panel.router,
        &uri,
        &[("last-event-id", "2026-11-10T07:07:21.200000000Z")],
    )
    .await
    .rest()
    .await
    .to_owned();
    let after = open(
        &panel.router,
        &format!("{uri}?after=2026-11-10T07:07:20.100000000Z"),
        &[],
    )
    .await
    .rest()
    .await
    .to_owned();
    let both = open(
        &panel.router,
        &format!("{uri}?after=2026-11-10T07:07:20.100000000Z"),
        &[("last-event-id", "2026-11-10T07:07:22.300000000Z")],
    )
    .await
    .rest()
    .await
    .to_owned();

    assert_eq!(texts(&resumed), ["Running job: build"]);
    assert_eq!(texts(&after), ["Listening for Jobs", "Running job: build"]);
    assert_eq!(texts(&both), Vec::<String>::new());
    assert!(both.ends_with("event: end\ndata: {\"reason\":\"stopped\"}\n\n"));
    assert_eq!(
        panel.runtime.reads.lock().unwrap()[0].since,
        Some(time("2026-11-10T07:07:21.2Z"))
    );
}

#[tokio::test]
async fn refuses_to_follow_the_log_of_no_runner_or_from_what_it_cannot_read() {
    let panel = panel(three_lines()).await;
    let uri = format!("/api/runners/{}/logs/stream", panel.id);
    let json_of = |answer: &Answer| -> Value { serde_json::from_str(&answer.read).unwrap() };

    for (uri, headers, status, field) in [
        (
            "/api/runners/67e55044-10b1-426f-9247-bb680e5fe0c8/logs/stream".to_owned(),
            vec![],
            StatusCode::NOT_FOUND,
            None,
        ),
        (
            "/api/runners/not-an-id/logs/stream".to_owned(),
            vec![],
            StatusCode::NOT_FOUND,
            None,
        ),
        (
            format!("{uri}?lines=0"),
            vec![],
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("lines"),
        ),
        (
            format!("{uri}?after=yesterday"),
            vec![],
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("after"),
        ),
        (
            uri.clone(),
            vec![("last-event-id", "42")],
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("after"),
        ),
        (
            format!("{uri}?follow=yes"),
            vec![],
            StatusCode::BAD_REQUEST,
            None,
        ),
    ] {
        let mut answer = open(&panel.router, &uri, &headers).await;
        answer.rest().await;

        assert_eq!(answer.status, status, "{uri}");
        assert_eq!(
            answer.headers[header::CONTENT_TYPE],
            "application/json",
            "{uri}"
        );
        assert_eq!(json_of(&answer)["field"].as_str(), field, "{uri}");
    }
}

#[tokio::test]
async fn ends_the_log_it_follows_when_the_server_is_asked_to_stop_without_saying_the_runner_did() {
    let panel = panel(three_lines()).await;
    let (stop, stopping) = oneshot::channel::<()>();
    let router = panel.router.clone().layer(Extension(Shutdown::on(async {
        let _ = stopping.await;
    })));

    let mut answer = open(
        &router,
        &format!("/api/runners/{}/logs/stream", panel.id),
        &[],
    )
    .await;
    answer.until("Running job: build").await;
    stop.send(()).unwrap();
    let read = answer.rest().await;

    assert!(!read.contains("event: end"), "{read}");
    // The runner, for its part, runs on.
    assert!(panel.live.is_some());
}

#[tokio::test]
async fn downloads_a_runners_whole_log_each_line_after_its_time() {
    let mut logged = three_lines();
    logged.push(line(None, "Error grabbing logs"));
    let panel = panel(logged).await;

    let mut answer = open(
        &panel.router,
        &format!("/api/runners/{}/logs/download", panel.id),
        &[],
    )
    .await;
    let read = answer.rest().await.to_owned();

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(
        answer.headers[header::CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert_eq!(
        answer.headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"builder.log\""
    );
    assert_eq!(
        read,
        "2026-11-10T07:07:20.100000000Z Connected to GitHub\n\
         2026-11-10T07:07:21.200000000Z Listening for Jobs\n\
         2026-11-10T07:07:22.300000000Z Running job: build\n\
         Error grabbing logs\n"
    );
    assert_eq!(*panel.runtime.reads.lock().unwrap(), [LogRead::default()]);
}

#[tokio::test]
async fn sends_a_long_log_as_it_reads_it() {
    let logged = (0..20_000)
        .map(|number| line(Some("2026-11-10T07:07:20Z"), &format!("line {number}")))
        .collect();
    let panel = panel(logged).await;

    let mut answer = open(
        &panel.router,
        &format!("/api/runners/{}/logs/download", panel.id),
        &[],
    )
    .await;
    let mut chunks = 0;
    while let Some(chunk) = answer.body.next().await {
        answer
            .read
            .push_str(std::str::from_utf8(&chunk.unwrap()).unwrap());
        chunks += 1;
    }

    assert_eq!(answer.headers.get(header::CONTENT_LENGTH), None);
    assert!(chunks > 1, "it came at once");
    assert_eq!(answer.read.lines().count(), 20_000);
    assert!(answer.read.ends_with(" line 19999\n"));
}

#[tokio::test]
async fn refuses_to_download_the_log_of_no_runner() {
    let panel = panel(three_lines()).await;

    let mut answer = open(
        &panel.router,
        "/api/runners/67e55044-10b1-426f-9247-bb680e5fe0c8/logs/download",
        &[],
    )
    .await;
    let read = answer.rest().await.to_owned();

    assert_eq!(answer.status, StatusCode::NOT_FOUND);
    assert!(read.contains("there is no runner"), "{read}");
}
