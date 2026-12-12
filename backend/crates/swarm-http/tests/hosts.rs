//! Which requests the panel answers, by the names they carry: through the
//! router, the API and the web panel's files alike, as a browser led
//! astray by another site would ask for them.

use std::fs;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use serde_json::Value;
use swarm_application::{RunnerImages, RunnerService};
use swarm_http::AllowedHosts;
use swarm_memory::InMemoryRuntime;
use tempfile::TempDir;
use tower::ServiceExt;

/// A panel with its web panel, served as the names `hosts` lists.
fn panel(hosts: AllowedHosts) -> (Router, TempDir) {
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>panel</title>").unwrap();
    let service = Arc::new(RunnerService::new(
        Arc::new(InMemoryRuntime::new()),
        RunnerImages::default(),
    ));
    (
        swarm_http::router(service, Some(web.path()), hosts, None),
        web,
    )
}

/// Asks `router` for `uri`, as sent to `host` from the page `origin`.
async fn ask(
    router: &Router,
    method: Method,
    uri: &str,
    host: Option<&str>,
    origin: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(host) = host {
        request = request.header(header::HOST, host);
    }
    if let Some(origin) = origin {
        request = request.header(header::ORIGIN, origin);
    }
    let response = router
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn answers_what_is_sent_to_this_machine_or_to_an_address() {
    let (router, _web) = panel(AllowedHosts::default());

    for host in ["localhost:8080", "127.0.0.1:8080", "192.168.1.20:8080"] {
        let (status, _) = ask(&router, Method::GET, "/api/runners", Some(host), None).await;
        assert_eq!(status, StatusCode::OK, "{host}");
    }
}

#[tokio::test]
async fn refuses_what_a_site_sends_through_a_name_of_its_own() {
    let (router, _web) = panel(AllowedHosts::default());

    let (status, body) = ask(
        &router,
        Method::GET,
        "/api/runners",
        Some("rebound.example:8080"),
        None,
    )
    .await;

    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["error"],
        "this panel is not served as `rebound.example`; to reach it by that name, list the name in GRS_ALLOWED_HOSTS"
    );
}

#[tokio::test]
async fn refuses_the_web_panel_too_under_a_name_it_is_not_served_as() {
    let (router, _web) = panel(AllowedHosts::default());

    let (status, body) = ask(&router, Method::GET, "/", Some("rebound.example"), None).await;

    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body["error"].as_str().unwrap().contains("rebound.example"));
}

#[tokio::test]
async fn refuses_a_request_that_does_not_say_where_it_is_sent() {
    let (router, _web) = panel(AllowedHosts::default());

    let (status, body) = ask(&router, Method::GET, "/api/runners", None, None).await;

    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["error"],
        "the request does not say which host it is sent to"
    );
}

#[tokio::test]
async fn refuses_what_a_page_of_another_site_sends() {
    let (router, _web) = panel(AllowedHosts::default());
    let stop = "/api/runners/67e55044-10b1-426f-9247-bb680e5fe0c8/stop";

    let (theirs, body) = ask(
        &router,
        Method::POST,
        stop,
        Some("localhost:8080"),
        Some("https://elsewhere.example"),
    )
    .await;
    let (own, _) = ask(
        &router,
        Method::POST,
        stop,
        Some("localhost:8080"),
        Some("http://localhost:8080"),
    )
    .await;

    assert_eq!(theirs, StatusCode::FORBIDDEN);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("https://elsewhere.example")
    );
    // Its own page is answered: there is no such runner to stop.
    assert_eq!(own, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn answers_under_the_names_it_is_told_it_is_served_as() {
    let (router, _web) = panel(AllowedHosts::parse("runners.example.com").unwrap());

    let (named, _) = ask(
        &router,
        Method::GET,
        "/api/runners",
        Some("runners.example.com"),
        Some("https://runners.example.com"),
    )
    .await;
    let (other, _) = ask(
        &router,
        Method::GET,
        "/api/runners",
        Some("other.example.com"),
        None,
    )
    .await;

    assert_eq!(named, StatusCode::OK);
    assert_eq!(other, StatusCode::FORBIDDEN);
}
