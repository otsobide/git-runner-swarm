use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use swarm_application::RunnerError;
use swarm_application::ports::{ForgeError, RuntimeError};
use swarm_domain::InvalidValue;

/// Why a request failed, answered as a status and a JSON body:
/// `{"error": "why", "field": "which"}`, the field there when one value is
/// to blame, so a form can point at it.
#[derive(Debug)]
pub(crate) enum ApiError {
    /// A value the domain refused.
    Invalid(InvalidValue),
    /// A body or query that is not what the endpoint takes.
    Malformed(String),
    /// A path naming no runner, not even by the shape of its id.
    NoSuchRunner(String),
    /// A path naming no endpoint.
    NoSuchEndpoint,
    /// A request sent to a name the panel is not served as, or from a page
    /// that is not the panel's, and why it is not answered.
    Refused(String),
    /// A use case that could not be carried out.
    Runner(RunnerError),
    /// A request the panel asks a password for, which shows neither a
    /// session nor the password.
    NotLoggedIn,
    /// A password that is not the panel's.
    WrongPassword,
    /// A password not even looked at, after too many wrong ones, and the
    /// seconds until one is again.
    TooManyGuesses(u64),
    /// A path naming no image runners can be created from.
    NoSuchImage(String),
}

#[derive(Serialize)]
struct ErrorBody {
    error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    field: Option<&'static str>,
}

impl ApiError {
    fn status(&self) -> StatusCode {
        match self {
            ApiError::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
            ApiError::Malformed(_) => StatusCode::BAD_REQUEST,
            ApiError::NoSuchRunner(_) | ApiError::NoSuchEndpoint | ApiError::NoSuchImage(_) => {
                StatusCode::NOT_FOUND
            }
            ApiError::Refused(_) => StatusCode::FORBIDDEN,
            ApiError::Runner(error) => match error {
                RunnerError::NotFound(_) | RunnerError::Runtime(RuntimeError::NotFound(_)) => {
                    StatusCode::NOT_FOUND
                }
                RunnerError::NameTaken { .. } => StatusCode::CONFLICT,
                RunnerError::UnknownImage(_)
                | RunnerError::NoImageForForge(_)
                | RunnerError::ImageForgeMismatch { .. } => StatusCode::UNPROCESSABLE_ENTITY,
                RunnerError::Runtime(RuntimeError::Unreachable(_)) => {
                    StatusCode::SERVICE_UNAVAILABLE
                }
                RunnerError::Runtime(
                    RuntimeError::ImageUnavailable { .. } | RuntimeError::Failed(_),
                )
                | RunnerError::Forge(
                    ForgeError::Refused { .. } | ForgeError::Unreachable(_) | ForgeError::Failed(_),
                ) => StatusCode::BAD_GATEWAY,
                RunnerError::TokenNeeded { .. }
                | RunnerError::ReplacementNeedsAccount { .. }
                | RunnerError::ReplacementNeedsOneJob
                | RunnerError::Forge(ForgeError::ScopeNotFound { .. }) => {
                    StatusCode::UNPROCESSABLE_ENTITY
                }
            },
            ApiError::NotLoggedIn | ApiError::WrongPassword => StatusCode::UNAUTHORIZED,
            ApiError::TooManyGuesses(_) => StatusCode::TOO_MANY_REQUESTS,
        }
    }

    /// The value to blame, named as the domain names it.
    fn field(&self) -> Option<&'static str> {
        match self {
            ApiError::Invalid(error) => Some(error.field()),
            ApiError::Runner(RunnerError::NameTaken { .. }) => Some("runner name"),
            ApiError::Runner(
                RunnerError::UnknownImage(_) | RunnerError::ImageForgeMismatch { .. },
            ) => Some("image"),
            ApiError::Runner(RunnerError::NoImageForForge(_)) => Some("forge"),
            ApiError::Runner(RunnerError::TokenNeeded { .. }) => Some("registration token"),
            ApiError::Runner(RunnerError::Forge(ForgeError::ScopeNotFound { .. })) => Some("URL"),
            ApiError::Runner(
                RunnerError::ReplacementNeedsAccount { .. } | RunnerError::ReplacementNeedsOneJob,
            ) => Some("replacement"),
            _ => None,
        }
    }

    fn message(&self) -> String {
        match self {
            ApiError::Invalid(error) => error.to_string(),
            ApiError::Malformed(reason) | ApiError::Refused(reason) => reason.clone(),
            ApiError::NoSuchRunner(id) => format!("there is no runner {id}"),
            ApiError::NoSuchEndpoint => "there is no such endpoint".to_owned(),
            ApiError::Runner(error) => error.to_string(),
            ApiError::NotLoggedIn => {
                "this panel asks for its password: log in, or send it as `Authorization: Bearer`"
                    .to_owned()
            }
            ApiError::WrongPassword => "that is not the panel's password".to_owned(),
            ApiError::TooManyGuesses(seconds) => {
                format!("too many wrong passwords; none is taken for the next {seconds} seconds")
            }
            ApiError::NoSuchImage(key) => RunnerError::UnknownImage(key.clone()).to_string(),
        }
    }
}

impl From<InvalidValue> for ApiError {
    fn from(error: InvalidValue) -> Self {
        ApiError::Invalid(error)
    }
}

impl From<RunnerError> for ApiError {
    fn from(error: RunnerError) -> Self {
        ApiError::Runner(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        let body = ErrorBody {
            error: self.message(),
            field: self.field(),
        };
        if status.is_server_error() {
            tracing::warn!(status = status.as_u16(), "{}", body.error);
        }
        let mut response = (status, Json(body)).into_response();
        // How to be let in, and when to try again, where a client looks
        // for them.
        match self {
            ApiError::NotLoggedIn | ApiError::WrongPassword => {
                response
                    .headers_mut()
                    .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            }
            ApiError::TooManyGuesses(seconds) => {
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
            }
            _ => {}
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use swarm_domain::{Forge, ImageReference, RunnerId, RunnerName, RunnerScope};

    use super::*;

    fn status(error: impl Into<ApiError>) -> StatusCode {
        error.into().status()
    }

    async fn body(error: ApiError) -> Value {
        let body = axum::body::to_bytes(error.into_response().into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    fn name_taken() -> RunnerError {
        RunnerError::NameTaken {
            name: RunnerName::new("builder").unwrap(),
            scope: RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
        }
    }

    #[test]
    fn answers_a_refused_value_as_unprocessable() {
        let refused = RunnerName::new("two words").unwrap_err();

        assert_eq!(status(refused), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[test]
    fn answers_a_runner_that_is_not_there_as_not_found() {
        let id = RunnerId::generate();

        assert_eq!(status(RunnerError::NotFound(id)), StatusCode::NOT_FOUND);
        assert_eq!(
            status(ApiError::NoSuchRunner("x".to_owned())),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn answers_a_request_it_does_not_take_as_forbidden() {
        assert_eq!(
            status(ApiError::Refused("not served as that".to_owned())),
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn answers_a_name_already_taken_as_a_conflict() {
        assert_eq!(status(name_taken()), StatusCode::CONFLICT);
    }

    #[test]
    fn answers_an_image_it_cannot_create_from_as_unprocessable() {
        assert_eq!(
            status(RunnerError::UnknownImage("gitea".to_owned())),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            status(RunnerError::NoImageForForge(Forge::GitHub)),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }

    #[test]
    fn answers_a_runner_needing_a_token_as_unprocessable_naming_the_token() {
        let needed = || RunnerError::TokenNeeded {
            forge: Forge::GitHub,
            address: swarm_domain::ForgeAddress::parse("https://github.com").unwrap(),
        };

        assert_eq!(status(needed()), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(ApiError::from(needed()).field(), Some("registration token"));
    }

    #[test]
    fn answers_a_runner_that_cannot_be_replaced_as_unprocessable_naming_the_replacement() {
        let no_account = || RunnerError::ReplacementNeedsAccount {
            forge: Forge::GitHub,
            address: swarm_domain::ForgeAddress::parse("https://github.com").unwrap(),
        };

        assert_eq!(status(no_account()), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            status(RunnerError::ReplacementNeedsOneJob),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(ApiError::from(no_account()).field(), Some("replacement"));
        assert_eq!(
            ApiError::from(RunnerError::ReplacementNeedsOneJob).field(),
            Some("replacement")
        );
    }

    #[test]
    fn answers_a_forge_that_issued_no_token_as_a_bad_gateway_or_names_the_url_it_does_not_know() {
        let refused = ForgeError::Refused {
            reason: "bad credentials".to_owned(),
            needs: "it needs the `repo` scope".to_owned(),
        };
        let unknown = || ForgeError::ScopeNotFound {
            scope: RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
            reason: "there is no such repository".to_owned(),
        };

        assert_eq!(status(RunnerError::Forge(refused)), StatusCode::BAD_GATEWAY);
        assert_eq!(
            status(RunnerError::Forge(ForgeError::Unreachable(
                "timed out".to_owned()
            ))),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            status(RunnerError::Forge(ForgeError::Failed("500".to_owned()))),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            status(RunnerError::Forge(unknown())),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            ApiError::from(RunnerError::Forge(unknown())).field(),
            Some("URL")
        );
    }

    #[test]
    fn answers_an_engine_out_of_reach_as_unavailable_and_a_failing_one_as_a_bad_gateway() {
        let unreachable = RunnerError::Runtime(RuntimeError::Unreachable("no socket".to_owned()));
        let failed = RunnerError::Runtime(RuntimeError::Failed("conflict".to_owned()));
        let unpullable = RunnerError::Runtime(RuntimeError::ImageUnavailable {
            image: ImageReference::new("nope:never").unwrap(),
            reason: "manifest unknown".to_owned(),
        });

        assert_eq!(status(unreachable), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(status(failed), StatusCode::BAD_GATEWAY);
        assert_eq!(status(unpullable), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn says_why_and_which_field_is_to_blame() {
        let refused = RunnerName::new("two words").unwrap_err();

        assert_eq!(
            body(refused.into()).await,
            json!({
                "error": "invalid runner name: ` ` is not allowed; only letters, digits, `-`, `_` and `.` are",
                "field": "runner name",
            })
        );
        assert_eq!(body(name_taken().into()).await["field"], "runner name");
    }

    #[tokio::test]
    async fn names_no_field_when_no_one_value_is_to_blame() {
        let body = body(ApiError::NoSuchEndpoint).await;

        assert_eq!(body, json!({ "error": "there is no such endpoint" }));
    }

    #[test]
    fn answers_a_request_that_must_log_in_as_unauthorized() {
        assert_eq!(status(ApiError::NotLoggedIn), StatusCode::UNAUTHORIZED);
        assert_eq!(status(ApiError::WrongPassword), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn says_how_to_be_let_in_and_when_to_try_again() {
        let unauthorized = ApiError::NotLoggedIn.into_response();
        let too_many = ApiError::TooManyGuesses(42).into_response();

        assert_eq!(unauthorized.headers()[header::WWW_AUTHENTICATE], "Bearer");
        assert_eq!(too_many.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(too_many.headers()[header::RETRY_AFTER], "42");
    }

    #[tokio::test]
    async fn says_a_wrong_password_is_wrong_and_nothing_of_the_right_one() {
        assert_eq!(
            body(ApiError::WrongPassword).await,
            json!({ "error": "that is not the panel's password" })
        );
        assert_eq!(
            body(ApiError::TooManyGuesses(42)).await,
            json!({ "error": "too many wrong passwords; none is taken for the next 42 seconds" })
        );
    }

    #[tokio::test]
    async fn answers_an_image_a_path_names_that_is_not_there_as_not_found() {
        let missing = || ApiError::NoSuchImage("gitea".to_owned());

        assert_eq!(status(missing()), StatusCode::NOT_FOUND);
        assert_eq!(
            body(missing()).await,
            json!({ "error": "there is no runner image `gitea`" })
        );
    }
}
