//! Who the panel answers when it is given a password: through the router,
//! the API and the web panel's files alike, as a browser that logs in and
//! a script that sends the password would ask for them.

use std::fs;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use serde_json::{Value, json};
use swarm_application::ports::RunnerImage;
use swarm_application::{RunnerImages, RunnerService};
use swarm_github::GitHubOfficialImage;
use swarm_http::{AllowedHosts, Password};
use swarm_memory::InMemoryRuntime;
use tempfile::TempDir;
use tower::ServiceExt;

const PASSWORD: &str = "correct horse";
const HOST: &str = "localhost:8080";

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Answer {
    /// The cookie the answer sets, as `Set-Cookie` writes it.
    fn set_cookie(&self) -> Option<&str> {
        self.headers
            .get(header::SET_COOKIE)
            .map(|cookie| cookie.to_str().unwrap())
    }

    /// The cookie the answer sets, as a browser sends it back.
    fn cookie(&self) -> String {
        let cookie = self.set_cookie().expect("the answer sets a cookie");
        cookie.split(';').next().unwrap().to_owned()
    }
}

/// A panel with its web panel, asking for `password` if there is one.
fn panel(password: Option<&str>) -> (Router, TempDir) {
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>panel</title>").unwrap();
    let images =
        RunnerImages::new([Arc::new(GitHubOfficialImage::default()) as Arc<dyn RunnerImage>]);
    let service = Arc::new(RunnerService::new(Arc::new(InMemoryRuntime::new()), images));
    let password = password.map(|password| Password::new(password).unwrap());
    (
        swarm_http::router(service, Some(web.path()), AllowedHosts::default(), password),
        web,
    )
}

/// A panel asking for [`PASSWORD`].
fn locked() -> (Router, TempDir) {
    panel(Some(PASSWORD))
}

/// Asks `router` for `uri` as a request sent to [`HOST`] would, with the
/// `headers` given besides, and `body` as its JSON body if there is one.
async fn ask(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Answer {
    let mut request = Request::builder().method(method).uri(uri);
    if !headers.iter().any(|(name, _)| *name == "host") {
        request = request.header(header::HOST, HOST);
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = match body {
        Some(body) => request
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned())),
        None => request.body(Body::empty()),
    }
    .unwrap();

    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    Answer {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

async fn get(router: &Router, uri: &str, headers: &[(&str, &str)]) -> Answer {
    ask(router, Method::GET, uri, headers, None).await
}

/// Logs in with `password`, as the web panel's form does.
async fn log_in(router: &Router, password: &str) -> Answer {
    let body = json!({ "password": password }).to_string();
    ask(router, Method::POST, "/api/session", &[], Some(&body)).await
}

#[tokio::test]
async fn asks_nothing_of_anybody_without_a_password() {
    let (router, _web) = panel(None);

    let session = get(&router, "/api/session", &[]).await;
    let runners = get(&router, "/api/runners", &[]).await;
    let logged_in = log_in(&router, "anything at all").await;
    let logged_out = ask(&router, Method::DELETE, "/api/session", &[], None).await;

    assert_eq!(session.status, StatusCode::OK);
    assert_eq!(
        session.body,
        json!({ "login": false, "authenticated": true })
    );
    assert_eq!(runners.status, StatusCode::OK);
    assert_eq!(logged_in.status, StatusCode::NO_CONTENT);
    assert_eq!(logged_in.set_cookie(), None);
    assert_eq!(logged_out.status, StatusCode::NO_CONTENT);
    assert_eq!(logged_out.set_cookie(), None);
}

#[tokio::test]
async fn refuses_the_api_to_who_has_not_logged_in() {
    let (router, _web) = locked();
    let runner =
        r#"{"url":"https://github.com/otsobide/mindweaver","name":"builder","token":"AESOHC2S"}"#;

    for (method, uri, body) in [
        (Method::GET, "/api/runners", None),
        (Method::POST, "/api/runners", Some(runner)),
        (Method::GET, "/api/images", None),
        (
            Method::DELETE,
            "/api/runners/67e55044-10b1-426f-9247-bb680e5fe0c8",
            None,
        ),
    ] {
        let refused = ask(&router, method.clone(), uri, &[], body).await;

        assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{method} {uri}");
        assert_eq!(
            refused.body,
            json!({
                "error": "this panel asks for its password: log in, or send it as `Authorization: Bearer`"
            })
        );
        assert_eq!(refused.headers[header::WWW_AUTHENTICATE], "Bearer");
    }
}

#[tokio::test]
async fn refuses_endpoints_it_knows_nothing_of_as_it_refuses_the_others() {
    let (router, _web) = locked();

    // Whatever the API comes to have is guarded by being under `/api`:
    // answered `401` here, not the `404` of a path that names no endpoint.
    for uri in [
        "/api/runners/67e55044-10b1-426f-9247-bb680e5fe0c8/logs/stream",
        "/api/nothing-here",
        "/api",
        "/api/",
        "/api/health/",
        "/api/session/",
    ] {
        let refused = get(&router, uri, &[]).await;

        assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    let logged_in = log_in(&router, PASSWORD).await;
    let found = get(
        &router,
        "/api/nothing-here",
        &[("cookie", &logged_in.cookie())],
    )
    .await;
    assert_eq!(found.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn answers_its_health_and_its_own_page_to_anyone() {
    let (router, _web) = locked();

    let health = get(&router, "/api/health", &[]).await;
    let page = get(&router, "/", &[]).await;
    let route = get(&router, "/runners/67e55044", &[]).await;

    assert_eq!(health.status, StatusCode::OK);
    assert_eq!(health.body, json!({ "status": "ok" }));
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(route.status, StatusCode::OK);
    // Only asking after its health is open, not telling it anything.
    let told = ask(&router, Method::POST, "/api/health", &[], None).await;
    assert_eq!(told.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn says_whether_it_asks_for_a_password_and_whether_one_is_logged_in() {
    let (router, _web) = locked();

    let before = get(&router, "/api/session", &[]).await;
    let logged_in = log_in(&router, PASSWORD).await;
    let after = get(&router, "/api/session", &[("cookie", &logged_in.cookie())]).await;

    assert_eq!(before.status, StatusCode::OK);
    assert_eq!(
        before.body,
        json!({ "login": true, "authenticated": false })
    );
    assert_eq!(after.body, json!({ "login": true, "authenticated": true }));
}

#[tokio::test]
async fn logs_in_with_the_password_and_answers_the_sessions_cookie() {
    let (router, _web) = locked();

    let logged_in = log_in(&router, PASSWORD).await;

    assert_eq!(logged_in.status, StatusCode::NO_CONTENT);
    assert_eq!(logged_in.body, Value::Null);
    let cookie = logged_in.set_cookie().unwrap();
    let (session, attributes) = cookie.split_once("; ").unwrap();
    let (name, token) = session.split_once('=').unwrap();
    assert_eq!(name, "grs_session_8080");
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(
        attributes,
        "HttpOnly; SameSite=Strict; Path=/; Max-Age=604800"
    );

    let runners = get(&router, "/api/runners", &[("cookie", session)]).await;
    assert_eq!(runners.status, StatusCode::OK);
    assert_eq!(runners.body, json!([]));
    // The cookie is not sent again with every answer, only when it is due.
    assert_eq!(runners.set_cookie(), None);
}

#[tokio::test]
async fn keeps_the_cookie_to_https_when_a_proxy_says_the_request_came_over_it() {
    let (router, _web) = locked();
    let body = json!({ "password": PASSWORD }).to_string();

    let over_https = ask(
        &router,
        Method::POST,
        "/api/session",
        &[("x-forwarded-proto", "https")],
        Some(&body),
    )
    .await;
    let over_http = ask(
        &router,
        Method::POST,
        "/api/session",
        &[("x-forwarded-proto", "http")],
        Some(&body),
    )
    .await;

    assert!(over_https.set_cookie().unwrap().ends_with("; Secure"));
    assert!(!over_http.set_cookie().unwrap().contains("Secure"));
}

#[tokio::test]
async fn names_its_cookie_for_the_port_it_is_reached_on() {
    let (router, _web) = locked();
    let body = json!({ "password": PASSWORD }).to_string();

    let tunnelled = ask(
        &router,
        Method::POST,
        "/api/session",
        &[("host", "localhost:9000")],
        Some(&body),
    )
    .await;
    let session = tunnelled.cookie();

    assert!(session.starts_with("grs_session_9000="), "{session}");
    // The cookie of the panel on another port of this host is not this
    // panel's, whatever it holds.
    let (_, token) = session.split_once('=').unwrap();
    let other = format!("grs_session_8080={token}");
    let mine = get(
        &router,
        "/api/runners",
        &[("host", "localhost:9000"), ("cookie", &session)],
    )
    .await;
    let theirs = get(
        &router,
        "/api/runners",
        &[("host", "localhost:9000"), ("cookie", &other)],
    )
    .await;
    assert_eq!(mine.status, StatusCode::OK);
    assert_eq!(theirs.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn refuses_a_wrong_password_and_opens_no_session() {
    let (router, _web) = locked();

    let refused = log_in(&router, "correct horsf").await;

    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        refused.body,
        json!({ "error": "that is not the panel's password" })
    );
    assert_eq!(refused.set_cookie(), None);
}

#[tokio::test]
async fn refuses_a_body_that_is_not_a_password_without_repeating_it() {
    let (router, _web) = locked();

    for body in [
        "",
        "correct horse",
        r#"{"pasword": "correct horse"}"#,
        r#"{"password": "correct horse", "remember": true}"#,
        r#"{"password": 12345678}"#,
        "[]",
        "null",
    ] {
        let refused = ask(&router, Method::POST, "/api/session", &[], Some(body)).await;

        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            refused.body,
            json!({ "error": "the body is not `{\"password\": \"...\"}` and nothing else" }),
            "{body}"
        );
        assert_eq!(refused.set_cookie(), None);
    }
}

#[tokio::test]
async fn logs_out_forgetting_the_session_and_clearing_its_cookie() {
    let (router, _web) = locked();
    let session = log_in(&router, PASSWORD).await.cookie();
    let other = log_in(&router, PASSWORD).await.cookie();

    let logged_out = ask(
        &router,
        Method::DELETE,
        "/api/session",
        &[("cookie", &session)],
        None,
    )
    .await;

    assert_eq!(logged_out.status, StatusCode::NO_CONTENT);
    assert_eq!(
        logged_out.set_cookie(),
        Some("grs_session_8080=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0")
    );
    // The cookie is refused from then on, even kept by who had it.
    let after = get(&router, "/api/runners", &[("cookie", &session)]).await;
    let state = get(&router, "/api/session", &[("cookie", &session)]).await;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED);
    assert_eq!(state.body, json!({ "login": true, "authenticated": false }));
    // Another browser's session is its own.
    let elsewhere = get(&router, "/api/runners", &[("cookie", &other)]).await;
    assert_eq!(elsewhere.status, StatusCode::OK);
}

#[tokio::test]
async fn logs_out_who_is_not_logged_in_just_the_same() {
    let (router, _web) = locked();

    let logged_out = ask(&router, Method::DELETE, "/api/session", &[], None).await;

    assert_eq!(logged_out.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn takes_the_place_of_a_browsers_session_when_it_logs_in_again() {
    let (router, _web) = locked();
    let first = log_in(&router, PASSWORD).await.cookie();
    let body = json!({ "password": PASSWORD }).to_string();

    let second = ask(
        &router,
        Method::POST,
        "/api/session",
        &[("cookie", &first)],
        Some(&body),
    )
    .await
    .cookie();

    assert_ne!(first, second);
    let old = get(&router, "/api/runners", &[("cookie", &first)]).await;
    let new = get(&router, "/api/runners", &[("cookie", &second)]).await;
    assert_eq!(old.status, StatusCode::UNAUTHORIZED);
    assert_eq!(new.status, StatusCode::OK);
}

#[tokio::test]
async fn answers_a_script_that_sends_the_password_as_a_bearer_token() {
    let (router, _web) = locked();
    let runner =
        r#"{"url":"https://github.com/otsobide/mindweaver","name":"builder","token":"AESOHC2S"}"#;
    let authorization = format!("Bearer {PASSWORD}");
    let script = [("authorization", authorization.as_str())];

    let created = ask(&router, Method::POST, "/api/runners", &script, Some(runner)).await;
    let listed = get(&router, "/api/runners", &script).await;
    let session = get(&router, "/api/session", &script).await;

    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(listed.body[0]["name"], "builder");
    // Nothing is set for a script to keep: it sends the password each time.
    assert_eq!(listed.set_cookie(), None);
    assert_eq!(
        session.body,
        json!({ "login": true, "authenticated": true })
    );
}

#[tokio::test]
async fn refuses_a_script_that_sends_another_password_or_sends_it_otherwise() {
    let (router, _web) = locked();

    let wrong = get(
        &router,
        "/api/runners",
        &[("authorization", "Bearer correct horsf")],
    )
    .await;
    let basic = get(
        &router,
        "/api/runners",
        // `:correct horse`, as HTTP's basic scheme would send it.
        &[("authorization", "Basic OmNvcnJlY3QgaG9yc2U=")],
    )
    .await;
    let in_the_address = get(&router, "/api/runners?password=correct%20horse", &[]).await;

    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        wrong.body,
        json!({ "error": "that is not the panel's password" })
    );
    assert_eq!(basic.status, StatusCode::UNAUTHORIZED);
    assert_eq!(in_the_address.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn checks_the_names_a_request_carries_before_who_sent_it() {
    let (router, _web) = locked();
    let session = log_in(&router, PASSWORD).await.cookie();
    let authorization = format!("Bearer {PASSWORD}");

    // Sent to a name the panel is not served as, or from another site's
    // page: refused as such, logged in or not, password or not.
    for headers in [
        vec![("host", "rebound.example:8080")],
        vec![
            ("host", "rebound.example:8080"),
            ("cookie", session.as_str()),
        ],
        vec![
            ("host", "rebound.example:8080"),
            ("authorization", authorization.as_str()),
        ],
        vec![
            ("origin", "https://elsewhere.example"),
            ("cookie", session.as_str()),
        ],
    ] {
        let refused = get(&router, "/api/runners", &headers).await;

        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{headers:?}");
    }
    // Nor does another site's page get to guess the password.
    let body = json!({ "password": PASSWORD }).to_string();
    let guessed = ask(
        &router,
        Method::POST,
        "/api/session",
        &[("origin", "https://elsewhere.example")],
        Some(&body),
    )
    .await;
    assert_eq!(guessed.status, StatusCode::FORBIDDEN);
    assert_eq!(guessed.set_cookie(), None);
}

#[tokio::test]
async fn takes_no_password_after_too_many_wrong_ones() {
    let (router, _web) = locked();
    let session = log_in(&router, PASSWORD).await.cookie();
    let authorization = format!("Bearer {PASSWORD}");
    for _ in 0..5 {
        assert_eq!(
            log_in(&router, "a wrong guess").await.status,
            StatusCode::UNAUTHORIZED
        );
        let script = get(&router, "/api/runners", &[("authorization", "Bearer nope")]).await;
        assert_eq!(script.status, StatusCode::UNAUTHORIZED);
    }

    // Not even the right one, from the form or from a script.
    let form = log_in(&router, PASSWORD).await;
    let script = get(
        &router,
        "/api/runners",
        &[("authorization", &authorization)],
    )
    .await;
    let state = get(
        &router,
        "/api/session",
        &[("authorization", &authorization)],
    )
    .await;

    for refused in [&form, &script, &state] {
        assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            refused.body,
            json!({ "error": "too many wrong passwords; none is taken for the next 60 seconds" })
        );
        assert_eq!(refused.headers[header::RETRY_AFTER], "60");
    }
    assert_eq!(form.set_cookie(), None);
    // Who logged in before carries on, and anyone can still see that the
    // panel asks for a password.
    let logged_in = get(&router, "/api/runners", &[("cookie", &session)]).await;
    let anyone = get(&router, "/api/session", &[]).await;
    assert_eq!(logged_in.status, StatusCode::OK);
    assert_eq!(
        anyone.body,
        json!({ "login": true, "authenticated": false })
    );
}
