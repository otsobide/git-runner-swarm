use std::error::Error;
use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use http_body_util::{BodyExt, Empty, Limited};
use hyper::body::Bytes;
use hyper::header::{ACCEPT, AUTHORIZATION, CONTENT_LENGTH, HeaderMap, HeaderValue, USER_AGENT};
use hyper::{Method, Request, StatusCode};
use hyper_rustls::{ConfigBuilderExt, HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use rustls::{ClientConfig, RootCertStore};
use serde::Deserialize;
use swarm_application::ports::{ForgeAccount, ForgeError, ForgeRunner};
use swarm_domain::{
    AccessToken, Forge, ForgeAddress, RegistrationToken, RunnerName, RunnerScope, ScopeKind,
};

use crate::ApiAddress;

/// An account on GitHub, held as a personal access token, classic or
/// fine-grained: what the panel asks GitHub's REST API with.
///
/// The token is sent to the API's address and nowhere else, in the
/// `Authorization` header of each request: a redirect is never followed,
/// so GitHub itself cannot send it elsewhere. It is never logged, by this
/// adapter or by what it is built on, and never part of an error.
///
/// Another way of holding an account on GitHub, a GitHub App for one,
/// would be another adapter of [`ForgeAccount`] beside this one, sharing
/// what it says of the API.
pub struct GitHubTokenAccount {
    address: ForgeAddress,
    api: ApiAddress,
    /// The `Authorization` header every request carries, marked as
    /// sensitive, so nothing that prints a request's headers shows it.
    authorization: HeaderValue,
    client: Client<HttpsConnector<HttpConnector>, Empty<Bytes>>,
    timeout: Duration,
}

/// How long GitHub is given to answer one request, from connecting to the
/// last byte of its answer. Listing the panel's runners waits on GitHub
/// when what it said has grown old: no longer than this.
const TIMEOUT: Duration = Duration::from_secs(10);

/// How long GitHub is given to accept a connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// The version of GitHub's REST API the adapter is written against.
const API_VERSION: &str = "2022-11-28";

/// How many runners GitHub is asked for at once, the most it answers.
const PAGE_SIZE: usize = 100;

/// The most pages of runners read for one scope: more runners than any
/// scope has, and an end to what a faulty answer could have the panel
/// ask.
const MAX_PAGES: usize = 100;

/// The longest answer read from GitHub: several times a full page of
/// runners.
const MAX_ANSWER: usize = 4 * 1024 * 1024;

impl GitHubTokenAccount {
    /// Where GitHub is, for the runners of GitHub itself.
    pub const GITHUB: &'static str = "https://github.com";

    /// An account on the GitHub at `address` (what its runners' URLs
    /// start with), asked through the API at `api`, with `token`.
    ///
    /// # Errors
    ///
    /// When the API is an `https` one and the system has no root
    /// certificates to know GitHub's by.
    pub fn new(token: &AccessToken, api: ApiAddress, address: ForgeAddress) -> io::Result<Self> {
        let mut authorization = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
            .map_err(|_| io::Error::other("the token cannot be sent in a header"))?;
        authorization.set_sensitive(true);
        Ok(Self {
            client: Client::builder(TokioExecutor::new()).build(connector(&api)?),
            address,
            api,
            authorization,
            timeout: TIMEOUT,
        })
    }

    /// The same account, giving GitHub `timeout` to answer each request.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The address of the API the account is asked through.
    pub fn api(&self) -> &ApiAddress {
        &self.api
    }

    /// Sends one request, and answers what GitHub did: its status, its
    /// headers and its body.
    async fn send(&self, method: Method, path: &str) -> Result<Answer, ForgeError> {
        let mut request = Request::builder()
            .method(&method)
            .uri(self.api.url_of(path))
            .header(AUTHORIZATION, &self.authorization)
            .header(ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", API_VERSION)
            .header(
                USER_AGENT,
                concat!("git-runner-swarm/", env!("CARGO_PKG_VERSION")),
            );
        if method == Method::POST {
            // No request has a body, which GitHub wants said of one that
            // could have had one, and the client does not say on its own.
            request = request.header(CONTENT_LENGTH, "0");
        }
        let request = request.body(Empty::new()).map_err(|error| {
            ForgeError::Failed(format!("{path} is no path of GitHub's: {error}"))
        })?;

        let answered = tokio::time::timeout(self.timeout, async {
            let response = self
                .client
                .request(request)
                .await
                .map_err(|error| self.unreachable(&chain(&error)))?;
            let (head, body) = response.into_parts();
            let body = Limited::new(body, MAX_ANSWER)
                .collect()
                .await
                .map_err(|error| self.unreachable(&format!("its answer broke off: {error}")))?
                .to_bytes();
            Ok(Answer {
                status: head.status,
                headers: head.headers,
                body,
            })
        })
        .await
        .unwrap_or_else(|_| {
            Err(self.unreachable(&format!(
                "it did not answer within {} seconds",
                self.timeout.as_secs()
            )))
        });
        match &answered {
            Ok(answer) => {
                tracing::debug!(%method, path, status = answer.status.as_u16(), "asked GitHub");
            }
            Err(error) => tracing::debug!(%method, path, "asked GitHub: {error}"),
        }
        answered
    }

    fn unreachable(&self, reason: &str) -> ForgeError {
        ForgeError::Unreachable(format!("GitHub's API at {}: {reason}", self.api))
    }

    /// Every runner GitHub lists for `scope`, page after page.
    async fn listed(&self, scope: &RunnerScope) -> Result<Vec<Listed>, ForgeError> {
        let mut runners: Vec<Listed> = Vec::new();
        for page in 1..=MAX_PAGES {
            let path = format!(
                "{}/actions/runners?per_page={PAGE_SIZE}&page={page}",
                prefix(scope)
            );
            let answer = self.send(Method::GET, &path).await?;
            if answer.status != StatusCode::OK {
                return Err(answer.refusal(scope));
            }
            let listing: Listing = answer.read()?;
            let read = listing.runners.len();
            runners.extend(listing.runners);
            if read < PAGE_SIZE || runners.len() >= listing.total_count {
                break;
            }
        }
        Ok(runners)
    }
}

/// How the adapter reaches the API: over TLS, with the system's root
/// certificates (those of `SSL_CERT_FILE`, when it is set, as for a
/// GitHub Enterprise Server with a certificate authority of its own), or
/// in the clear when the API's address is an `http` one, as the stand-in
/// the tests ask is.
fn connector(api: &ApiAddress) -> io::Result<HttpsConnector<HttpConnector>> {
    let tls = ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(io::Error::other)?;
    let tls = match tls.clone().with_native_roots() {
        Ok(tls) => tls,
        Err(error) if api.is_encrypted() => {
            return Err(io::Error::other(format!(
                "there are no root certificates to know GitHub's API by: {error}"
            )));
        }
        // Nothing is encrypted, so nothing is verified.
        Err(_) => tls.with_root_certificates(RootCertStore::empty()),
    }
    .with_no_client_auth();

    let mut http = HttpConnector::new();
    http.enforce_http(false);
    http.set_connect_timeout(Some(CONNECT_TIMEOUT));
    Ok(HttpsConnectorBuilder::new()
        .with_tls_config(tls)
        .https_or_http()
        .enable_http1()
        .wrap_connector(http))
}

impl fmt::Debug for GitHubTokenAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubTokenAccount")
            .field("address", &self.address.to_string())
            .field("api", &self.api.to_string())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl ForgeAccount for GitHubTokenAccount {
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
        let path = format!("{}/actions/runners/registration-token", prefix(scope));
        let answer = self.send(Method::POST, &path).await?;
        if answer.status != StatusCode::CREATED {
            return Err(answer.refusal(scope));
        }
        let issued: Issued = answer.read()?;
        RegistrationToken::new(issued.token).map_err(|error| {
            ForgeError::Failed(format!(
                "GitHub issued a token no runner can register with: {}",
                error.reason()
            ))
        })
    }

    async fn runners(&self, scope: &RunnerScope) -> Result<Vec<ForgeRunner>, ForgeError> {
        Ok(self
            .listed(scope)
            .await?
            .into_iter()
            .map(|listed| ForgeRunner {
                online: listed.status == "online",
                busy: listed.busy,
                name: listed.name,
            })
            .collect())
    }

    async fn remove_runner(
        &self,
        scope: &RunnerScope,
        name: &RunnerName,
    ) -> Result<(), ForgeError> {
        // GitHub removes a runner by an id of its own, which only its
        // list tells.
        let listed = self.listed(scope).await?;
        let Some(runner) = listed
            .iter()
            .find(|listed| listed.name.eq_ignore_ascii_case(name.as_str()))
        else {
            return Ok(());
        };
        let path = format!("{}/actions/runners/{}", prefix(scope), runner.id);
        let answer = self.send(Method::DELETE, &path).await?;
        match answer.status {
            // Gone between the list and now: removed all the same.
            StatusCode::NO_CONTENT | StatusCode::NOT_FOUND => Ok(()),
            _ => Err(answer.refusal(scope)),
        }
    }
}

/// The path GitHub's API has a scope's runners under. An owner's are an
/// organization's: GitHub has no runners for a personal account, only
/// for each of its repositories.
fn prefix(scope: &RunnerScope) -> String {
    match scope.repository() {
        Some(repository) => format!("/repos/{}/{repository}", scope.owner()),
        None => format!("/orgs/{}", scope.owner()),
    }
}

/// What a token must be allowed, to manage the runners of `scope`.
fn needs(scope: &RunnerScope) -> &'static str {
    match scope.kind() {
        ScopeKind::Repository => {
            "for a repository's runners, a classic token needs the `repo` scope, and a fine-grained one the repository permission \"Administration\", read and write, on that repository, of which its owner must be an administrator"
        }
        ScopeKind::Owner => {
            "for an organization's runners, a classic token needs the `admin:org` scope, and a fine-grained one the organization permission \"Self-hosted runners\", read and write, its owner being an owner of the organization"
        }
    }
}

/// What GitHub answered a request.
struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Answer {
    /// The body, read as the JSON GitHub answers a request it carried
    /// out.
    fn read<'a, T: Deserialize<'a>>(&'a self) -> Result<T, ForgeError> {
        serde_json::from_slice(&self.body).map_err(|error| {
            ForgeError::Failed(format!(
                "GitHub answered {} with what the panel cannot read: {error}",
                self.status
            ))
        })
    }

    /// Why GitHub did not carry out a request about `scope`, from the
    /// status it answered with.
    fn refusal(&self, scope: &RunnerScope) -> ForgeError {
        let said = self.said();
        match self.status {
            StatusCode::UNAUTHORIZED => ForgeError::Refused {
                reason: format!(
                    "GitHub does not know it{said}, so the token in GRS_GITHUB_TOKEN is mistyped, has expired or was revoked"
                ),
                needs: needs(scope).to_owned(),
            },
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS if self.is_rate_limit() => {
                ForgeError::Failed(format!(
                    "GitHub answers the panel's token no more requests for now{said}: it has asked as much as a token may in an hour, or too fast"
                ))
            }
            StatusCode::FORBIDDEN => ForgeError::Refused {
                reason: format!("GitHub does not let it manage the runners of {scope}{said}"),
                needs: needs(scope).to_owned(),
            },
            StatusCode::NOT_FOUND => ForgeError::ScopeNotFound {
                scope: scope.clone(),
                reason: format!("{}; {}", not_found(scope), needs(scope)),
            },
            status if status.is_redirection() => ForgeError::ScopeNotFound {
                scope: scope.clone(),
                reason: "GitHub says it has moved: renamed or transferred, its runners are to be created again under its new URL".to_owned(),
            },
            status => ForgeError::Failed(format!("GitHub answered {status}{said}")),
        }
    }

    /// Whether a refusal is GitHub limiting how much a token asks, not
    /// what it may ask.
    fn is_rate_limit(&self) -> bool {
        self.headers
            .get("x-ratelimit-remaining")
            .is_some_and(|remaining| remaining == "0")
            || self.headers.contains_key("retry-after")
            || self.message().to_ascii_lowercase().contains("rate limit")
    }

    /// The `message` of GitHub's answer when it is an error's: what
    /// GitHub says went wrong.
    fn message(&self) -> String {
        #[derive(Deserialize)]
        struct Failure {
            message: String,
        }
        serde_json::from_slice::<Failure>(&self.body)
            .map(|failure| failure.message)
            .unwrap_or_default()
    }

    /// GitHub's message, as an aside to end a sentence with: on one line,
    /// and no longer than a line. Nothing when GitHub said nothing.
    fn said(&self) -> String {
        let message: String = self
            .message()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(200)
            .collect();
        if message.is_empty() {
            String::new()
        } else {
            format!(" (\"{message}\")")
        }
    }
}

fn not_found(scope: &RunnerScope) -> &'static str {
    match scope.kind() {
        ScopeKind::Repository => {
            "GitHub knows no such repository, or does not let the token see its runners"
        }
        ScopeKind::Owner => {
            "GitHub knows no such organization, or does not let the token see its runners, and has none for a personal account, only for each of its repositories"
        }
    }
}

/// An error and what caused it, down to the first cause: what a client
/// says of a request that never got its answer is in its causes.
fn chain(error: &dyn Error) -> String {
    let mut said = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        said.push_str(": ");
        said.push_str(&error.to_string());
        cause = error.source();
    }
    said
}

/// What GitHub answers a request for a registration token with. Its
/// `Debug` is not derived: it holds the token.
#[derive(Deserialize)]
struct Issued {
    token: String,
}

/// A page of the runners GitHub lists for a scope.
#[derive(Debug, Deserialize)]
struct Listing {
    total_count: usize,
    runners: Vec<Listed>,
}

/// A runner as GitHub lists it.
#[derive(Debug, Deserialize)]
struct Listed {
    id: u64,
    name: String,
    /// `online` or `offline`.
    status: String,
    busy: bool,
}
