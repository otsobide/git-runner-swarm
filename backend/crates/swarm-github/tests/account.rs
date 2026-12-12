//! The account on GitHub against a stand-in for GitHub's API: an HTTP
//! server started by each test, which writes down what it is asked and
//! answers as GitHub does, or as a test has it answer. What is checked
//! is what the adapter sends (where, how, and with the token where it
//! belongs) and what it makes of each answer.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use swarm_application::ports::{ForgeAccount, ForgeError};
use swarm_domain::{AccessToken, Forge, ForgeAddress, RunnerName, RunnerScope};
use swarm_github::{ApiAddress, GitHubTokenAccount};
use tokio::net::TcpListener;

const TOKEN: &str = "github_pat_NEVER0SHOWN1ANYWHERE";
const REPOSITORY: &str = "https://github.com/otsobide/mindweaver";
const ORGANIZATION: &str = "https://github.com/otsobide";

/// A request the stand-in was sent.
#[derive(Debug, Clone)]
struct Asked {
    method: Method,
    /// The path, with its query if it has one.
    path: String,
    headers: HeaderMap,
}

impl Asked {
    fn header(&self, name: impl TryInto<HeaderName>) -> &str {
        let Ok(name) = name.try_into() else {
            panic!("not a header's name");
        };
        self.headers
            .get(name)
            .map_or("", |value| value.to_str().unwrap())
    }
}

/// An answer a test has the stand-in give: its status, its headers beyond
/// the usual, and its body.
type Answer = (StatusCode, Vec<(&'static str, String)>, Value);

#[derive(Default)]
struct Told {
    asked: Vec<Asked>,
    /// The runners GitHub lists, for whichever scope is asked about.
    runners: Vec<Value>,
    /// What to answer every request with, in place of what GitHub would.
    answer: Option<Answer>,
    /// What to answer a request to remove a runner with, in place of
    /// removing it.
    removal: Option<(StatusCode, Value)>,
    /// How long to wait before answering.
    delay: Duration,
}

/// A stand-in for GitHub's API, listening on a port of its own.
struct StandIn {
    address: SocketAddr,
    told: Arc<Mutex<Told>>,
}

impl StandIn {
    async fn start() -> Self {
        let told = Arc::new(Mutex::new(Told::default()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = Router::new().fallback(answer).with_state(told.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { address, told }
    }

    /// An account whose API is this stand-in, under `path`.
    fn account_under(&self, path: &str) -> GitHubTokenAccount {
        GitHubTokenAccount::new(
            &AccessToken::new(TOKEN).unwrap(),
            ApiAddress::parse(&format!("http://{}{path}", self.address)).unwrap(),
            ForgeAddress::parse("https://github.com").unwrap(),
        )
        .unwrap()
    }

    fn account(&self) -> GitHubTokenAccount {
        self.account_under("")
    }

    fn asked(&self) -> Vec<Asked> {
        self.told.lock().unwrap().asked.clone()
    }

    /// What was asked, as `METHOD path` lines.
    fn requests(&self) -> Vec<String> {
        self.asked()
            .iter()
            .map(|asked| format!("{} {}", asked.method, asked.path))
            .collect()
    }

    fn lists(&self, runners: impl IntoIterator<Item = Value>) {
        self.told.lock().unwrap().runners = runners.into_iter().collect();
    }

    fn answers(&self, status: StatusCode, body: Value) {
        self.answers_with(status, [], body);
    }

    fn answers_with(
        &self,
        status: StatusCode,
        headers: impl IntoIterator<Item = (&'static str, String)>,
        body: Value,
    ) {
        self.told.lock().unwrap().answer = Some((status, headers.into_iter().collect(), body));
    }

    fn answers_removals(&self, status: StatusCode, body: Value) {
        self.told.lock().unwrap().removal = Some((status, body));
    }

    fn answers_after(&self, delay: Duration) {
        self.told.lock().unwrap().delay = delay;
    }
}

/// Answers as GitHub's API does, as far as the adapter asks it.
async fn answer(State(told): State<Arc<Mutex<Told>>>, request: Request) -> Response {
    let path = request
        .uri()
        .path_and_query()
        .map_or_else(String::new, ToString::to_string);
    let (delay, answer) = {
        let mut told = told.lock().unwrap();
        told.asked.push(Asked {
            method: request.method().clone(),
            path: path.clone(),
            headers: request.headers().clone(),
        });
        (told.delay, told.answer.clone())
    };
    tokio::time::sleep(delay).await;
    if let Some((status, headers, body)) = answer {
        let mut response = Response::builder().status(status);
        for (name, value) in headers {
            response = response.header(name, value);
        }
        return response.body(Body::from(body.to_string())).unwrap();
    }

    let mut told = told.lock().unwrap();
    let (resource, query) = path.split_once('?').unwrap_or((&path, ""));
    let within = resource
        .split_once("/actions/runners")
        .map(|(_, within)| within);
    match (request.method(), within) {
        (&Method::POST, Some("/registration-token")) => (
            StatusCode::CREATED,
            json!({ "token": "AFRESHTOKEN", "expires_at": "2026-12-12T13:00:00.000Z" }).to_string(),
        )
            .into_response(),
        (&Method::GET, Some("")) => {
            let parameter = |name: &str| {
                query
                    .split('&')
                    .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
                    .and_then(|value| value.parse::<usize>().ok())
            };
            let (size, page) = (
                parameter("per_page").unwrap_or(30),
                parameter("page").unwrap_or(1),
            );
            let listed: Vec<&Value> = told
                .runners
                .iter()
                .skip((page - 1) * size)
                .take(size)
                .collect();
            json!({ "total_count": told.runners.len(), "runners": listed })
                .to_string()
                .into_response()
        }
        (&Method::DELETE, Some(_)) if told.removal.is_some() => {
            let (status, body) = told.removal.clone().unwrap();
            (status, body.to_string()).into_response()
        }
        (&Method::DELETE, Some(id)) => {
            let id: u64 = id.trim_start_matches('/').parse().unwrap();
            told.runners.retain(|runner| runner["id"] != id);
            StatusCode::NO_CONTENT.into_response()
        }
        _ => (
            StatusCode::NOT_FOUND,
            json!({ "message": "Not Found" }).to_string(),
        )
            .into_response(),
    }
}

fn scope(url: &str) -> RunnerScope {
    RunnerScope::parse_url(url).unwrap()
}

fn listed(id: u64, name: &str, status: &str, busy: bool) -> Value {
    json!({
        "id": id,
        "name": name,
        "os": "linux",
        "status": status,
        "busy": busy,
        "ephemeral": false,
        "labels": [{ "id": 1, "name": "self-hosted", "type": "read-only" }],
    })
}

#[tokio::test]
async fn is_an_account_on_github_where_it_is_told_github_is() {
    let github = StandIn::start().await;

    let account = github.account();

    assert_eq!(account.forge(), Forge::GitHub);
    assert_eq!(account.address().to_string(), "https://github.com");
    assert_eq!(
        account.api().to_string(),
        format!("http://{}", github.address)
    );
}

#[tokio::test]
async fn asks_for_a_repositorys_registration_token_with_its_own_as_the_bearer() {
    let github = StandIn::start().await;

    let token = github
        .account()
        .registration_token(&scope(REPOSITORY))
        .await
        .unwrap();

    assert_eq!(token.expose(), "AFRESHTOKEN");
    let asked = github.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].method, Method::POST);
    assert_eq!(
        asked[0].path,
        "/repos/otsobide/mindweaver/actions/runners/registration-token"
    );
    assert_eq!(
        asked[0].header(header::AUTHORIZATION),
        format!("Bearer {TOKEN}")
    );
    assert_eq!(
        asked[0].header(header::ACCEPT),
        "application/vnd.github+json"
    );
    assert_eq!(asked[0].header("x-github-api-version"), "2022-11-28");
    assert!(
        asked[0]
            .header(header::USER_AGENT)
            .starts_with("git-runner-swarm/")
    );
    assert_eq!(asked[0].header(header::CONTENT_LENGTH), "0");
}

#[tokio::test]
async fn asks_for_an_owners_registration_token_as_an_organizations() {
    let github = StandIn::start().await;

    github
        .account()
        .registration_token(&scope(ORGANIZATION))
        .await
        .unwrap();

    assert_eq!(
        github.requests(),
        ["POST /orgs/otsobide/actions/runners/registration-token"]
    );
}

#[tokio::test]
async fn asks_under_the_path_an_enterprise_servers_api_is_under() {
    let github = StandIn::start().await;

    github
        .account_under("/api/v3/")
        .registration_token(&scope("https://ghe.example.com/otsobide/mindweaver"))
        .await
        .unwrap();

    assert_eq!(
        github.requests(),
        ["POST /api/v3/repos/otsobide/mindweaver/actions/runners/registration-token"]
    );
}

#[tokio::test]
async fn lists_the_runners_github_lists_for_a_scope_and_how_each_is() {
    let github = StandIn::start().await;
    github.lists([
        listed(1, "idle", "online", false),
        listed(2, "busy", "online", true),
        listed(3, "away", "offline", false),
    ]);

    let runners = github.account().runners(&scope(REPOSITORY)).await.unwrap();

    let seen: Vec<(&str, bool, bool)> = runners
        .iter()
        .map(|runner| (runner.name.as_str(), runner.online, runner.busy))
        .collect();
    assert_eq!(
        seen,
        [
            ("idle", true, false),
            ("busy", true, true),
            ("away", false, false)
        ]
    );
    assert_eq!(
        github.requests(),
        ["GET /repos/otsobide/mindweaver/actions/runners?per_page=100&page=1"]
    );
    assert_eq!(
        github.asked()[0].header(header::AUTHORIZATION),
        format!("Bearer {TOKEN}")
    );
}

#[tokio::test]
async fn lists_a_scopes_runners_page_after_page() {
    let github = StandIn::start().await;
    github.lists((1..=250).map(|id| listed(id, &format!("runner-{id}"), "online", id % 2 == 0)));

    let runners = github
        .account()
        .runners(&scope(ORGANIZATION))
        .await
        .unwrap();

    assert_eq!(runners.len(), 250);
    assert_eq!(runners[0].name, "runner-1");
    assert_eq!(runners[249].name, "runner-250");
    assert!(runners[249].busy);
    assert_eq!(
        github.requests(),
        [
            "GET /orgs/otsobide/actions/runners?per_page=100&page=1",
            "GET /orgs/otsobide/actions/runners?per_page=100&page=2",
            "GET /orgs/otsobide/actions/runners?per_page=100&page=3",
        ]
    );
}

#[tokio::test]
async fn asks_for_one_page_more_only_when_the_last_was_full() {
    let github = StandIn::start().await;
    github.lists((1..=100).map(|id| listed(id, &format!("runner-{id}"), "online", false)));

    let runners = github
        .account()
        .runners(&scope(ORGANIZATION))
        .await
        .unwrap();

    assert_eq!(runners.len(), 100);
    assert_eq!(github.requests().len(), 1);
}

#[tokio::test]
async fn removes_the_runner_github_lists_under_a_name_by_the_id_github_gives_it() {
    let github = StandIn::start().await;
    github.lists([
        listed(7, "tester", "online", false),
        listed(42, "Builder", "offline", false),
    ]);

    github
        .account()
        .remove_runner(&scope(REPOSITORY), &RunnerName::new("builder").unwrap())
        .await
        .unwrap();

    assert_eq!(
        github.requests(),
        [
            "GET /repos/otsobide/mindweaver/actions/runners?per_page=100&page=1",
            "DELETE /repos/otsobide/mindweaver/actions/runners/42",
        ]
    );
    assert_eq!(
        github.asked()[1].header(header::AUTHORIZATION),
        format!("Bearer {TOKEN}")
    );
    let left = github.account().runners(&scope(REPOSITORY)).await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].name, "tester");
}

#[tokio::test]
async fn removes_an_organizations_runner_under_the_organization() {
    let github = StandIn::start().await;
    github.lists([listed(9, "shared", "online", false)]);

    github
        .account()
        .remove_runner(&scope(ORGANIZATION), &RunnerName::new("shared").unwrap())
        .await
        .unwrap();

    assert_eq!(
        github.requests()[1],
        "DELETE /orgs/otsobide/actions/runners/9"
    );
}

#[tokio::test]
async fn takes_a_runner_github_does_not_list_for_removed_already() {
    let github = StandIn::start().await;
    github.lists([listed(7, "tester", "online", false)]);

    let removed = github
        .account()
        .remove_runner(&scope(REPOSITORY), &RunnerName::new("builder").unwrap())
        .await;

    assert!(removed.is_ok());
    assert_eq!(github.requests().len(), 1, "it removed something");
}

#[tokio::test]
async fn says_the_token_is_not_one_github_knows() {
    let github = StandIn::start().await;
    github.answers(
        StatusCode::UNAUTHORIZED,
        json!({ "message": "Bad credentials", "status": "401" }),
    );

    let error = github
        .account()
        .registration_token(&scope(REPOSITORY))
        .await
        .unwrap_err();

    assert!(matches!(error, ForgeError::Refused { .. }), "{error:?}");
    let said = error.to_string();
    assert!(
        said.starts_with(
            "the panel's token was refused: GitHub does not know it (\"Bad credentials\"), so the token in GRS_GITHUB_TOKEN is mistyped, has expired or was revoked"
        ),
        "{said}"
    );
    assert!(!said.contains(TOKEN));
}

#[tokio::test]
async fn says_which_permission_a_token_github_does_not_let_through_needs() {
    let github = StandIn::start().await;
    github.answers(
        StatusCode::FORBIDDEN,
        json!({ "message": "Resource not accessible by personal access token" }),
    );
    let account = github.account();

    let repository = account.runners(&scope(REPOSITORY)).await.unwrap_err();
    let organization = account
        .registration_token(&scope(ORGANIZATION))
        .await
        .unwrap_err();

    assert!(matches!(repository, ForgeError::Refused { .. }));
    let said = repository.to_string();
    assert!(
        said.contains(
            "GitHub does not let it manage the runners of https://github.com/otsobide/mindweaver (\"Resource not accessible by personal access token\")"
        ),
        "{said}"
    );
    assert!(said.contains("the `repo` scope"), "{said}");
    assert!(
        said.contains("repository permission \"Administration\""),
        "{said}"
    );
    let said = organization.to_string();
    assert!(said.contains("the `admin:org` scope"), "{said}");
    assert!(
        said.contains("organization permission \"Self-hosted runners\""),
        "{said}"
    );
}

#[tokio::test]
async fn tells_a_token_that_asked_too_much_from_one_that_may_not_ask() {
    let github = StandIn::start().await;
    github.answers_with(
        StatusCode::FORBIDDEN,
        [("x-ratelimit-remaining", "0".to_owned())],
        json!({ "message": "API rate limit exceeded for user ID 1." }),
    );

    let error = github
        .account()
        .runners(&scope(REPOSITORY))
        .await
        .unwrap_err();

    assert!(matches!(error, ForgeError::Failed(_)), "{error:?}");
    assert!(
        error
            .to_string()
            .contains("GitHub answers the panel's token no more requests for now"),
        "{error}"
    );
}

#[tokio::test]
async fn says_a_scope_github_does_not_know_or_show_the_token_was_not_found() {
    let github = StandIn::start().await;
    github.answers(StatusCode::NOT_FOUND, json!({ "message": "Not Found" }));
    let account = github.account();

    let repository = account
        .registration_token(&scope(REPOSITORY))
        .await
        .unwrap_err();
    let owner = account.runners(&scope(ORGANIZATION)).await.unwrap_err();

    assert!(
        matches!(&repository, ForgeError::ScopeNotFound { scope, .. } if scope.to_string() == REPOSITORY)
    );
    let said = repository.to_string();
    assert!(
        said.starts_with(
            "https://github.com/otsobide/mindweaver was not found with the panel's token: GitHub knows no such repository, or does not let the token see its runners"
        ),
        "{said}"
    );
    assert!(said.contains("the `repo` scope"), "{said}");
    let said = owner.to_string();
    assert!(said.contains("GitHub knows no such organization"), "{said}");
    assert!(said.contains("none for a personal account"), "{said}");
}

#[tokio::test]
async fn follows_no_redirect_so_the_token_goes_nowhere_but_the_api() {
    let github = StandIn::start().await;
    let elsewhere = StandIn::start().await;
    github.answers_with(
        StatusCode::TEMPORARY_REDIRECT,
        [(
            "location",
            format!(
                "http://{}/repositories/1/actions/runners",
                elsewhere.address
            ),
        )],
        json!({ "message": "Moved Permanently" }),
    );

    let error = github
        .account()
        .runners(&scope(REPOSITORY))
        .await
        .unwrap_err();

    assert!(
        matches!(error, ForgeError::ScopeNotFound { .. }),
        "{error:?}"
    );
    assert!(error.to_string().contains("it has moved"), "{error}");
    assert!(elsewhere.asked().is_empty(), "it followed the redirect");
}

#[tokio::test]
async fn says_github_failed_when_it_answers_anything_else() {
    let github = StandIn::start().await;
    github.answers(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "message": "Server Error" }),
    );
    let account = github.account();

    let failed = account.runners(&scope(REPOSITORY)).await.unwrap_err();

    assert!(matches!(failed, ForgeError::Failed(_)));
    assert_eq!(
        failed.to_string(),
        "the forge failed: GitHub answered 500 Internal Server Error (\"Server Error\")"
    );
}

#[tokio::test]
async fn says_github_failed_when_it_would_not_remove_a_runner() {
    let github = StandIn::start().await;
    github.lists([listed(42, "builder", "online", true)]);
    github.answers_removals(
        StatusCode::UNPROCESSABLE_ENTITY,
        json!({ "message": "Bad request - Runner \"builder\" is still running a job\"" }),
    );

    let error = github
        .account()
        .remove_runner(&scope(REPOSITORY), &RunnerName::new("builder").unwrap())
        .await
        .unwrap_err();

    assert!(matches!(error, ForgeError::Failed(_)), "{error:?}");
    assert!(
        error.to_string().contains("is still running a job"),
        "{error}"
    );
}

#[tokio::test]
async fn takes_a_runner_github_no_longer_has_when_asked_to_remove_it_for_removed() {
    let github = StandIn::start().await;
    github.lists([listed(42, "builder", "offline", false)]);
    github.answers_removals(StatusCode::NOT_FOUND, json!({ "message": "Not Found" }));

    let removed = github
        .account()
        .remove_runner(&scope(REPOSITORY), &RunnerName::new("builder").unwrap())
        .await;

    assert!(removed.is_ok(), "{removed:?}");
}

#[tokio::test]
async fn says_github_failed_when_its_answer_is_not_what_github_answers() {
    let github = StandIn::start().await;
    let account = github.account();

    github.answers(StatusCode::CREATED, json!({ "expires_at": "soon" }));
    let unreadable = account
        .registration_token(&scope(REPOSITORY))
        .await
        .unwrap_err();
    github.answers(StatusCode::CREATED, json!({ "token": "two words" }));
    let unusable = account
        .registration_token(&scope(REPOSITORY))
        .await
        .unwrap_err();

    assert!(
        matches!(unreadable, ForgeError::Failed(_)),
        "{unreadable:?}"
    );
    assert!(
        unreadable
            .to_string()
            .contains("with what the panel cannot read"),
        "{unreadable}"
    );
    assert!(matches!(unusable, ForgeError::Failed(_)), "{unusable:?}");
    assert!(!unusable.to_string().contains("two words"), "{unusable}");
}

#[tokio::test]
async fn says_github_cannot_be_reached_when_nothing_answers_at_its_address() {
    // A port nothing listens on: one the system gave out, and got back.
    let address = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let account = GitHubTokenAccount::new(
        &AccessToken::new(TOKEN).unwrap(),
        ApiAddress::parse(&format!("http://{address}")).unwrap(),
        ForgeAddress::parse("https://github.com").unwrap(),
    )
    .unwrap();

    let error = account
        .registration_token(&scope(REPOSITORY))
        .await
        .unwrap_err();

    assert!(matches!(error, ForgeError::Unreachable(_)), "{error:?}");
    let said = error.to_string();
    assert!(
        said.starts_with(&format!(
            "the forge cannot be reached: GitHub's API at http://{address}: "
        )),
        "{said}"
    );
    assert!(!said.contains(TOKEN));
}

#[tokio::test]
async fn gives_up_on_a_github_that_takes_too_long_to_answer() {
    let github = StandIn::start().await;
    github.answers_after(Duration::from_secs(30));
    let account = github.account().with_timeout(Duration::from_millis(200));

    let error = account.runners(&scope(REPOSITORY)).await.unwrap_err();

    assert!(matches!(error, ForgeError::Unreachable(_)), "{error:?}");
    assert!(
        error.to_string().contains("it did not answer within"),
        "{error}"
    );
}

#[tokio::test]
async fn never_shows_its_token_when_debugged() {
    let github = StandIn::start().await;

    let debugged = format!("{:?}", github.account());

    assert!(debugged.contains("https://github.com"), "{debugged}");
    assert!(!debugged.contains(TOKEN), "{debugged}");
    assert!(!debugged.contains("Bearer"), "{debugged}");
}
