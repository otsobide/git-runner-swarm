//! The API of a panel with an account on GitHub: requests through the
//! router, the application behind it, the in-memory runtime as its
//! engine, and an account that writes down what it is asked and answers
//! as a test has it.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};
use swarm_application::ports::{ForgeAccount, ForgeError, ForgeRunner, RunnerImage};
use swarm_application::{RunnerImages, RunnerService};
use swarm_domain::{Forge, ForgeAddress, RegistrationToken, RunnerName, RunnerScope};
use swarm_github::GitHubOfficialImage;
use swarm_http::AllowedHosts;
use swarm_memory::InMemoryRuntime;
use tower::ServiceExt;

const REPOSITORY: &str = "https://github.com/otsobide/mindweaver";

/// Why GitHub does not do what it is asked about a scope, as a test has
/// it fail.
type Failure = fn(&RunnerScope) -> ForgeError;

/// An account on GitHub that issues one token, lists what a test has it
/// list for every scope, and fails as a test has it fail.
struct Account {
    address: ForgeAddress,
    listed: Mutex<Vec<ForgeRunner>>,
    failure: Mutex<Option<Failure>>,
    tokens_asked_for: Mutex<Vec<String>>,
    removed: Mutex<Vec<String>>,
}

impl Account {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            address: ForgeAddress::parse("https://github.com").unwrap(),
            listed: Mutex::default(),
            failure: Mutex::default(),
            tokens_asked_for: Mutex::default(),
            removed: Mutex::default(),
        })
    }

    fn lists(&self, runners: impl IntoIterator<Item = (&'static str, bool, bool)>) {
        *self.listed.lock().unwrap() = runners
            .into_iter()
            .map(|(name, online, busy)| ForgeRunner {
                name: name.to_owned(),
                online,
                busy,
            })
            .collect();
    }

    fn fails_with(&self, failure: Failure) {
        *self.failure.lock().unwrap() = Some(failure);
    }

    fn answering(&self, scope: &RunnerScope) -> Result<(), ForgeError> {
        match *self.failure.lock().unwrap() {
            Some(failure) => Err(failure(scope)),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl ForgeAccount for Account {
    fn forge(&self) -> Forge {
        Forge::GitHub
    }

    fn address(&self) -> &ForgeAddress {
        &self.address
    }

    async fn registration_token(
        &self,
        scope: &RunnerScope,
    ) -> Result<RegistrationToken, ForgeError> {
        self.answering(scope)?;
        self.tokens_asked_for
            .lock()
            .unwrap()
            .push(scope.to_string());
        Ok(RegistrationToken::new("ASKEDOFGITHUB").unwrap())
    }

    async fn runners(&self, scope: &RunnerScope) -> Result<Vec<ForgeRunner>, ForgeError> {
        self.answering(scope)?;
        Ok(self.listed.lock().unwrap().clone())
    }

    async fn remove_runner(
        &self,
        scope: &RunnerScope,
        name: &RunnerName,
    ) -> Result<(), ForgeError> {
        self.answering(scope)?;
        self.removed.lock().unwrap().push(format!("{scope} {name}"));
        Ok(())
    }
}

struct Answer {
    status: StatusCode,
    body: Value,
}

/// The API of a panel with `account`, or with none.
fn router(account: Option<Arc<Account>>) -> Router {
    let images =
        RunnerImages::new([Arc::new(GitHubOfficialImage::default()) as Arc<dyn RunnerImage>]);
    let service = RunnerService::new(Arc::new(InMemoryRuntime::new()), images);
    let service = match account {
        Some(account) => service.with_account(account),
        None => service,
    };
    swarm_http::router(Arc::new(service), None, AllowedHosts::default(), None)
}

async fn send(router: &Router, method: Method, uri: &str, body: Option<Value>) -> Answer {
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
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    Answer {
        status,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

async fn get(router: &Router, uri: &str) -> Answer {
    send(router, Method::GET, uri, None).await
}

async fn create(router: &Router, body: Value) -> Answer {
    send(router, Method::POST, "/api/runners", Some(body)).await
}

/// A runner of the repository, with no token.
fn runner(name: &str) -> Value {
    json!({ "url": REPOSITORY, "name": name })
}

#[tokio::test]
async fn says_whether_the_panel_has_an_account_on_each_forge() {
    let without = get(&router(None), "/api/forges").await;
    let with = get(&router(Some(Account::new())), "/api/forges").await;

    assert_eq!(without.status, StatusCode::OK);
    assert_eq!(
        without.body,
        json!([{ "forge": "github", "account": false }])
    );
    assert_eq!(with.body, json!([{ "forge": "github", "account": true }]));
}

#[tokio::test]
async fn creates_a_runner_given_no_token_with_one_asked_of_github() {
    let account = Account::new();
    let router = router(Some(account.clone()));
    let mut blank = runner("tester");
    blank["token"] = json!("  ");

    let left_out = create(&router, runner("builder")).await;
    let blank = create(&router, blank).await;

    assert_eq!(left_out.status, StatusCode::CREATED, "{}", left_out.body);
    assert_eq!(blank.status, StatusCode::CREATED, "{}", blank.body);
    assert_eq!(
        *account.tokens_asked_for.lock().unwrap(),
        [REPOSITORY, REPOSITORY]
    );
}

#[tokio::test]
async fn asks_github_for_no_token_when_it_is_given_one() {
    let account = Account::new();
    let mut given = runner("builder");
    given["token"] = json!("AESOHC2SEXAMPLETOKEN");

    let created = create(&router(Some(account.clone())), given).await;

    assert_eq!(created.status, StatusCode::CREATED);
    assert!(account.tokens_asked_for.lock().unwrap().is_empty());
}

#[tokio::test]
async fn refuses_a_runner_given_no_token_without_an_account_naming_the_token() {
    let router = router(None);
    let mut blank = runner("tester");
    blank["token"] = json!("");

    for body in [runner("builder"), blank] {
        let refused = create(&router, body).await;

        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(refused.body["field"], "registration token");
        assert_eq!(
            refused.body["error"],
            "a registration token is needed: the panel has no account on github at https://github.com to ask for one"
        );
    }
}

#[tokio::test]
async fn answers_a_github_that_issues_no_token_as_a_bad_gateway_saying_why() {
    let account = Account::new();
    account.fails_with(|_| ForgeError::Refused {
        reason: "GitHub does not know it".to_owned(),
        needs: "a classic token needs the `repo` scope".to_owned(),
    });
    let router = router(Some(account));

    let refused = create(&router, runner("builder")).await;

    assert_eq!(refused.status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        refused.body,
        json!({
            "error": "the panel's token was refused: GitHub does not know it; a classic token needs the `repo` scope"
        })
    );
    assert_eq!(get(&router, "/api/runners").await.body, json!([]));
}

#[tokio::test]
async fn blames_the_url_for_a_scope_github_does_not_know() {
    let account = Account::new();
    account.fails_with(|scope| ForgeError::ScopeNotFound {
        scope: scope.clone(),
        reason: "GitHub knows no such repository".to_owned(),
    });

    let refused = create(&router(Some(account)), runner("builder")).await;

    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused.body["field"], "URL");
    assert_eq!(
        refused.body["error"],
        "https://github.com/otsobide/mindweaver was not found with the panel's token: GitHub knows no such repository"
    );
}

#[tokio::test]
async fn answers_each_runner_with_what_github_says_of_it() {
    let account = Account::new();
    account.lists([
        ("idle", true, false),
        ("busy", true, true),
        ("away", false, false),
    ]);
    let router = router(Some(account));
    for name in ["idle", "busy", "away", "unknown"] {
        create(&router, runner(name)).await;
    }

    let listed = get(&router, "/api/runners").await;

    assert_eq!(listed.status, StatusCode::OK);
    let said = |name: &str| {
        listed
            .body
            .as_array()
            .unwrap()
            .iter()
            .find(|runner| runner["name"] == name)
            .unwrap()["github"]
            .clone()
    };
    assert_eq!(said("idle"), json!({ "status": "online", "busy": false }));
    assert_eq!(said("busy"), json!({ "status": "online", "busy": true }));
    assert_eq!(said("away"), json!({ "status": "offline", "busy": false }));
    assert_eq!(
        said("unknown"),
        json!({ "status": "unregistered", "busy": false })
    );
}

#[tokio::test]
async fn answers_a_runner_asked_for_alone_with_what_github_says_of_it() {
    let account = Account::new();
    account.lists([("builder", true, true)]);
    let router = router(Some(account));

    let created = create(&router, runner("builder")).await;
    let id = created.body["id"].as_str().unwrap();
    let shown = get(&router, &format!("/api/runners/{id}")).await;
    let stopped = send(
        &router,
        Method::POST,
        &format!("/api/runners/{id}/stop"),
        None,
    )
    .await;

    let busy = json!({ "status": "online", "busy": true });
    assert_eq!(created.body["github"], busy);
    assert_eq!(shown.body["github"], busy);
    assert_eq!(stopped.body["github"], busy);
}

#[tokio::test]
async fn answers_runners_without_githubs_view_when_it_has_no_account() {
    let router = router(None);
    let mut given = runner("builder");
    given["token"] = json!("AESOHC2SEXAMPLETOKEN");

    let created = create(&router, given).await;
    let listed = get(&router, "/api/runners").await;

    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(created.body["github"], Value::Null);
    assert_eq!(listed.body[0]["github"], Value::Null);
}

#[tokio::test]
async fn lists_runners_without_githubs_view_when_github_cannot_be_asked() {
    let account = Account::new();
    account.fails_with(|_| ForgeError::Unreachable("timed out".to_owned()));
    let router = router(Some(account));
    let mut given = runner("builder");
    given["token"] = json!("AESOHC2SEXAMPLETOKEN");

    let created = create(&router, given).await;
    let listed = get(&router, "/api/runners").await;

    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["github"], Value::Null);
    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(listed.body[0]["name"], "builder");
    assert_eq!(listed.body[0]["github"], Value::Null);
}

#[tokio::test]
async fn creates_a_runner_replaced_after_each_job_and_says_it_is() {
    let router = router(Some(Account::new()));
    let mut replaced = runner("pool-1");
    replaced["lifecycle"] = json!("ephemeral");
    replaced["replace"] = json!(true);
    let mut left = runner("one-shot");
    left["lifecycle"] = json!("ephemeral");

    let replaced = create(&router, replaced).await;
    let left = create(&router, left).await;

    assert_eq!(replaced.status, StatusCode::CREATED, "{}", replaced.body);
    assert_eq!(replaced.body["replace"], true);
    assert_eq!(left.body["replace"], false);
    let listed = get(&router, "/api/runners?q=pool-1").await;
    assert_eq!(listed.body[0]["replace"], true);
}

#[tokio::test]
async fn refuses_to_replace_a_runner_that_takes_job_after_job_or_without_an_account() {
    let mut persistent = runner("builder");
    persistent["replace"] = json!(true);
    let mut ephemeral = runner("pool-1");
    ephemeral["lifecycle"] = json!("ephemeral");
    ephemeral["replace"] = json!(true);
    ephemeral["token"] = json!("AESOHC2SEXAMPLETOKEN");

    let job_after_job = create(&router(Some(Account::new())), persistent).await;
    let no_account = create(&router(None), ephemeral).await;

    assert_eq!(job_after_job.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(job_after_job.body["field"], "replacement");
    assert_eq!(
        job_after_job.body["error"],
        "only a runner that takes one job can be replaced after each: one that takes job after job is never done"
    );
    assert_eq!(no_account.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(no_account.body["field"], "replacement");
}

#[tokio::test]
async fn has_github_forget_a_runner_it_deletes() {
    let account = Account::new();
    let router = router(Some(account.clone()));
    let created = create(&router, runner("builder")).await;
    let uri = format!("/api/runners/{}", created.body["id"].as_str().unwrap());

    let deleted = send(&router, Method::DELETE, &uri, None).await;

    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_eq!(
        *account.removed.lock().unwrap(),
        [format!("{REPOSITORY} builder")]
    );
}

#[tokio::test]
async fn deletes_a_runner_github_cannot_be_told_of() {
    let account = Account::new();
    let router = router(Some(account.clone()));
    let created = create(&router, runner("builder")).await;
    let uri = format!("/api/runners/{}", created.body["id"].as_str().unwrap());
    account.fails_with(|_| ForgeError::Unreachable("timed out".to_owned()));

    let deleted = send(&router, Method::DELETE, &uri, None).await;

    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_eq!(get(&router, &uri).await.status, StatusCode::NOT_FOUND);
}
