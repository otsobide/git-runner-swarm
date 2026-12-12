//! Who may use the panel, when it is given a password.
//!
//! Without one the panel asks nothing of anybody, and is kept to the
//! people meant to use it by where it listens. Given one, it answers
//! nothing under `/api` but its health and the session's own endpoints
//! unless the request shows it knows the password: with the cookie of a
//! session opened by logging in, as the web panel does, or with the
//! password itself as a bearer token, as a script does.
//!
//! What is guarded is a path's prefix, not a list of endpoints, so an
//! endpoint added to the API is guarded without knowing of any of this.
//! The web panel's files are not: the page that asks for the password has
//! to load.
//!
//! Sessions are kept in memory, as everything the panel knows is kept
//! somewhere other than the panel: restarted, it has everyone log in
//! again. It is one password for whoever uses the panel, not accounts.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::hint::black_box;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Request, State};
use axum::http::uri::Authority;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ApiError;

/// How long a session lasts after it was last used.
const SESSION_LIFE: Duration = Duration::from_hours(7 * 24);

/// How long after a session's cookie was sent it is sent again, so the
/// browser keeps the cookie of a session in use for as long as the panel
/// keeps the session.
const COOKIE_LIFE_RENEWED_AFTER: Duration = Duration::from_hours(24);

/// The most sessions kept. One more, and the one used longest ago is
/// forgotten: a password shared by a few people is logged in with from a
/// few browsers, and memory is not what a panel that keeps nothing should
/// run out of.
const MAX_SESSIONS: usize = 100;

/// The most wrong passwords taken within [`GUESSES_COUNTED_FOR`]. After
/// them no password is looked at, right or wrong, until the oldest of them
/// is that old, which holds whoever is guessing to ten guesses a minute.
const MAX_WRONG_GUESSES: usize = 10;

/// How long a wrong password counts against the next ones.
const GUESSES_COUNTED_FOR: Duration = Duration::from_mins(1);

/// What the session's cookie is named, before the port it is for.
const COOKIE: &str = "grs_session";

/// The password the panel asks for.
///
/// Never shown: its `Debug` says only that a password is there, it has no
/// `Display` and nothing hands it out, so it cannot end up in a log line
/// or an error message. It is only ever compared with a guess, taking as
/// long whether the guess is right, nearly right or nothing like it.
#[derive(Clone)]
pub struct Password(String);

impl Password {
    /// The fewest characters a password has. Fewer, and guessing it is a
    /// matter of patience.
    pub const MIN_LENGTH: usize = 8;

    /// The password, exactly as given: a space is a character of it like
    /// any other. `None` when it has fewer than
    /// [`Password::MIN_LENGTH`] characters.
    pub fn new(password: impl Into<String>) -> Option<Self> {
        let password = password.into();
        (password.chars().count() >= Self::MIN_LENGTH).then_some(Self(password))
    }

    /// Whether `guess` is the password.
    ///
    /// Every byte of the guess is compared, with no stopping at the first
    /// that differs, so how long it takes says how long the guess is and
    /// nothing of how much of it is right.
    #[inline(never)]
    fn is(&self, guess: &[u8]) -> bool {
        let password = self.0.as_bytes();
        // Never empty: a password has MIN_LENGTH characters at least.
        let mut difference = password.len() ^ guess.len();
        for (at, byte) in guess.iter().enumerate() {
            difference |= usize::from(byte ^ password[at % password.len()]);
        }
        black_box(difference) == 0
    }
}

impl PartialEq for Password {
    /// Compared as a guess is, so that no comparison of a password takes
    /// longer the more of it is right.
    fn eq(&self, other: &Self) -> bool {
        self.is(other.0.as_bytes())
    }
}

impl Eq for Password {}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(<redacted>)")
    }
}

/// A session someone opened by logging in.
struct Session {
    /// When it ends unless it is used before.
    ends: Instant,
    /// When its cookie was last sent to the browser.
    cookie_sent: Instant,
}

/// How a request showed that whoever sent it knows the password.
enum Admitted {
    /// By the cookie of a session, which is sent again when it is due.
    Session { cookie: Option<HeaderValue> },
    /// By the password itself.
    Password,
}

/// Whether the panel asks for a password, and who has given it.
///
/// It has no `Debug`, as it holds the password and the sessions' tokens,
/// which are as good as the password while they last.
pub(crate) struct Login {
    password: Option<Password>,
    /// The sessions open, by their tokens.
    sessions: Mutex<HashMap<String, Session>>,
    /// When each wrong password still counted was given, oldest first.
    wrong_guesses: Mutex<VecDeque<Instant>>,
}

impl Login {
    /// A panel asking for `password`, or for none when there is none.
    pub(crate) fn new(password: Option<Password>) -> Self {
        Self {
            password,
            sessions: Mutex::new(HashMap::new()),
            wrong_guesses: Mutex::new(VecDeque::new()),
        }
    }

    /// Whether the panel asks for a password at all.
    fn is_asked(&self) -> bool {
        self.password.is_some()
    }

    /// Opens a session, and answers the token that names it: two random
    /// UUIDs, 244 bits from the system's generator, which nobody guesses.
    fn open(&self, now: Instant) -> String {
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let mut sessions = locked(&self.sessions);
        sessions.retain(|_, session| session.ends > now);
        if sessions.len() >= MAX_SESSIONS {
            let idlest = sessions
                .iter()
                .min_by_key(|(_, session)| session.ends)
                .map(|(token, _)| token.clone());
            if let Some(idlest) = idlest {
                sessions.remove(&idlest);
            }
        }
        sessions.insert(
            token.clone(),
            Session {
                ends: now + SESSION_LIFE,
                cookie_sent: now,
            },
        );
        token
    }

    /// Whether `token` names a session that has not ended, which being
    /// used keeps open for as long again. `Some(true)` when its cookie is
    /// due to be sent again.
    fn resume(&self, token: &str, now: Instant) -> Option<bool> {
        let mut sessions = locked(&self.sessions);
        let session = sessions.get_mut(token)?;
        if session.ends <= now {
            sessions.remove(token);
            return None;
        }
        session.ends = now + SESSION_LIFE;
        let due = now.duration_since(session.cookie_sent) >= COOKIE_LIFE_RENEWED_AFTER;
        if due {
            session.cookie_sent = now;
        }
        Some(due)
    }

    /// Ends the session `token` names, if it names one.
    fn forget(&self, token: &str) {
        locked(&self.sessions).remove(token);
    }

    /// Takes `guess` for the password, unless too many wrong ones were
    /// given lately: then it is not looked at, so that guessing faster
    /// finds nothing out sooner.
    fn check(&self, guess: &[u8], now: Instant) -> Result<(), ApiError> {
        let Some(password) = &self.password else {
            return Ok(());
        };
        let mut wrong = locked(&self.wrong_guesses);
        while wrong
            .front()
            .is_some_and(|given| now.duration_since(*given) >= GUESSES_COUNTED_FOR)
        {
            wrong.pop_front();
        }
        if let Some(oldest) = wrong.front().filter(|_| wrong.len() >= MAX_WRONG_GUESSES) {
            let wait = GUESSES_COUNTED_FOR.saturating_sub(now.duration_since(*oldest));
            let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
            return Err(ApiError::TooManyGuesses(seconds.max(1)));
        }
        if password.is(guess) {
            return Ok(());
        }
        wrong.push_back(now);
        if wrong.len() >= MAX_WRONG_GUESSES {
            tracing::warn!(
                "refused a wrong password, the last of too many: no password is taken for a while"
            );
        } else {
            tracing::warn!("refused a wrong password");
        }
        Err(ApiError::WrongPassword)
    }

    /// Whether a request with these headers, sent to `uri`, comes from
    /// someone who knows the password: it carries a session's cookie, or
    /// the password as a bearer token.
    fn admit(&self, headers: &HeaderMap, uri: &Uri, now: Instant) -> Result<Admitted, ApiError> {
        let name = cookie_name(headers, uri);
        if let Some(token) = cookie_value(headers, &name)
            && let Some(due) = self.resume(&token, now)
        {
            let cookie = due.then(|| cookie(&name, &token, SESSION_LIFE, is_https(headers)));
            return Ok(Admitted::Session { cookie });
        }
        match bearer(headers) {
            Some(guess) => self.check(guess, now).map(|()| Admitted::Password),
            None => Err(ApiError::NotLoggedIn),
        }
    }
}

/// What a mutex holds, whether or not something panicked while holding
/// it: nothing here is left half done between two statements.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a request must show it knows the password: all of the API but
/// the panel's health, which whatever runs the panel asks for with no
/// password to give, and the session's own endpoints, which are how the
/// password is given.
fn guarded(method: &Method, path: &str) -> bool {
    let Some(endpoint) = path.strip_prefix("/api") else {
        return false;
    };
    match endpoint {
        "/session" => false,
        "/health" => method != Method::GET,
        // `/apiary` would be a page of the web panel's, not the API.
        _ => endpoint.is_empty() || endpoint.starts_with('/'),
    }
}

/// Answers a request of the API only to who knows the password, when
/// `login` asks for one, and refuses it otherwise as the API refuses
/// anything, in JSON.
pub(crate) async fn guard(
    State(login): State<Arc<Login>>,
    request: Request,
    next: Next,
) -> Response {
    if !login.is_asked() || !guarded(request.method(), request.uri().path()) {
        return next.run(request).await;
    }
    match login.admit(request.headers(), request.uri(), Instant::now()) {
        Ok(Admitted::Session {
            cookie: Some(cookie),
        }) => {
            let mut response = next.run(request).await;
            response.headers_mut().append(header::SET_COOKIE, cookie);
            response
        }
        Ok(_) => next.run(request).await,
        Err(refusal) => refusal.into_response(),
    }
}

/// The session's endpoints, relative to where the API is mounted:
///
/// - `GET /session`: whether the panel asks for a password, and whether
///   the request may use the API.
/// - `POST /session`: logs in with `{"password": "…"}`, and sets the
///   session's cookie.
/// - `DELETE /session`: logs out, forgetting the session.
pub(crate) fn routes(login: Arc<Login>) -> Router {
    Router::new()
        .route("/session", get(show).post(log_in).delete(log_out))
        .with_state(login)
}

/// What `GET /session` answers.
#[derive(Serialize)]
struct SessionResponse {
    /// Whether the panel asks for a password.
    login: bool,
    /// Whether the request may use the rest of the API: it shows it knows
    /// the password, or there is none to know.
    authenticated: bool,
}

/// What `POST /session` takes. It has no `Debug`, to be logged by nothing.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LogInRequest {
    password: String,
}

async fn show(
    State(login): State<Arc<Login>>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Json<SessionResponse>, ApiError> {
    let authenticated = if login.is_asked() {
        match login.admit(&headers, &uri, Instant::now()) {
            Ok(_) => true,
            Err(ApiError::TooManyGuesses(wait)) => return Err(ApiError::TooManyGuesses(wait)),
            Err(_) => false,
        }
    } else {
        true
    };
    Ok(Json(SessionResponse {
        login: login.is_asked(),
        authenticated,
    }))
}

async fn log_in(
    State(login): State<Arc<Login>>,
    uri: Uri,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, ApiError> {
    if !login.is_asked() {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    // Read here rather than by the `Json` extractor, whose refusal quotes
    // what it could not read, and what it could not read may be a
    // password.
    let body = body.map_err(|rejection| ApiError::Malformed(rejection.body_text()))?;
    let request: LogInRequest = serde_json::from_slice(&body).map_err(|_| {
        ApiError::Malformed("the body is not `{\"password\": \"...\"}` and nothing else".to_owned())
    })?;

    let now = Instant::now();
    login.check(request.password.as_bytes(), now)?;
    let name = cookie_name(&headers, &uri);
    // Logging in again takes the place of the session the browser had.
    if let Some(previous) = cookie_value(&headers, &name) {
        login.forget(&previous);
    }
    let cookie = cookie(&name, &login.open(now), SESSION_LIFE, is_https(&headers));
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}

async fn log_out(State(login): State<Arc<Login>>, uri: Uri, headers: HeaderMap) -> Response {
    if !login.is_asked() {
        return StatusCode::NO_CONTENT.into_response();
    }
    let name = cookie_name(&headers, &uri);
    if let Some(token) = cookie_value(&headers, &name) {
        login.forget(&token);
    }
    let cleared = cookie(&name, "", Duration::ZERO, is_https(&headers));
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cleared)]).into_response()
}

/// The name of the session's cookie for the panel a request is sent to.
///
/// A browser keeps one jar of cookies for a host, whatever the port, so
/// two panels reached on two ports of one host, through two SSH tunnels
/// for one, would each take the other's cookie for its own, and logging
/// in to one would log out of the other. Each names its cookie for the
/// port it is reached on.
fn cookie_name(headers: &HeaderMap, uri: &Uri) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        // HTTP/2 says the host in the request's target, not in a header.
        .or_else(|| uri.authority().map(Authority::as_str));
    let port = host
        .and_then(|host| host.rsplit_once(':'))
        .map(|(_, port)| port)
        .filter(|port| {
            (1..=5).contains(&port.len()) && port.bytes().all(|digit| digit.is_ascii_digit())
        });
    match port {
        Some(port) => format!("{COOKIE}_{port}"),
        None => COOKIE.to_owned(),
    }
}

/// The value of the cookie `name` among those a request carries.
fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get_all(header::COOKIE).iter().find_map(|cookies| {
        String::from_utf8_lossy(cookies.as_bytes())
            .split(';')
            .filter_map(|cookie| cookie.trim().split_once('='))
            .find(|(named, _)| *named == name)
            .map(|(_, value)| value.to_owned())
    })
}

/// The session's cookie, as `Set-Cookie` sends it: kept from scripts
/// (`HttpOnly`), sent with no request another site causes (`SameSite`),
/// and with none over plain HTTP when it was set over HTTPS (`Secure`).
/// Its value is marked sensitive, for whatever would print the headers.
fn cookie(name: &str, token: &str, life: Duration, secure: bool) -> HeaderValue {
    let mut cookie = format!(
        "{name}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
        life.as_secs()
    );
    if secure {
        cookie.push_str("; Secure");
    }
    let mut cookie =
        HeaderValue::from_str(&cookie).expect("a cookie of letters, digits and punctuation");
    cookie.set_sensitive(true);
    cookie
}

/// Whether the request came over HTTPS, as far as the panel can tell:
/// it speaks plain HTTP itself, so only a proxy before it can say so.
fn is_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|protocol| protocol.to_str().ok())
        .and_then(|protocol| protocol.split(',').next())
        .is_some_and(|protocol| protocol.trim().eq_ignore_ascii_case("https"))
}

/// The password a request gives as a bearer token:
/// `Authorization: Bearer <password>`.
fn bearer(headers: &HeaderMap) -> Option<&[u8]> {
    let (scheme, password) = headers
        .get(header::AUTHORIZATION)?
        .as_bytes()
        .split_at_checked("Bearer ".len())?;
    scheme
        .eq_ignore_ascii_case(b"Bearer ")
        .then_some(password.trim_ascii_start())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD: &str = "correct horse";

    fn login() -> Login {
        Login::new(Password::new(PASSWORD))
    }

    fn days(days: u64) -> Duration {
        Duration::from_hours(days * 24)
    }

    fn headers(headers: &[(&'static str, &str)]) -> HeaderMap {
        headers
            .iter()
            .map(|(name, value)| {
                (
                    header::HeaderName::from_static(name),
                    HeaderValue::from_str(value).unwrap(),
                )
            })
            .collect()
    }

    fn uri() -> Uri {
        Uri::from_static("/api/runners")
    }

    #[test]
    fn takes_a_password_of_eight_characters_or_more() {
        assert!(Password::new("eight ch").is_some());
        assert!(Password::new("contraseña").is_some());
        assert!(Password::new("        ").is_some());
    }

    #[test]
    fn refuses_a_password_too_short_to_keep_anyone_out() {
        for short in ["", "hunter2", "ñññññññ"] {
            assert!(Password::new(short).is_none(), "{short}");
        }
    }

    #[test]
    fn never_shows_the_password() {
        let password = Password::new(PASSWORD).unwrap();

        assert_eq!(format!("{password:?}"), "Password(<redacted>)");
        assert_eq!(
            format!("{:?}", Some(&password)),
            "Some(Password(<redacted>))"
        );
    }

    #[test]
    fn tells_the_password_from_every_guess_that_is_not_it() {
        let password = Password::new(PASSWORD).unwrap();

        assert!(password.is(PASSWORD.as_bytes()));
        for guess in [
            "",
            "c",
            "correct",
            "correct hors",
            "correct horse ",
            "correct horsecorrect horse",
            "Correct horse",
            "correct horsf",
            "wrong, wholly",
        ] {
            assert!(!password.is(guess.as_bytes()), "{guess}");
        }
        assert_eq!(Password::new(PASSWORD), Password::new(PASSWORD));
        assert_ne!(Password::new(PASSWORD), Password::new("correct horses"));
    }

    #[test]
    fn opens_a_session_named_by_a_long_random_token() {
        let login = login();
        let now = Instant::now();

        let token = login.open(now);
        let another = login.open(now);

        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(token, another);
        assert_eq!(login.resume(&token, now), Some(false));
    }

    #[test]
    fn knows_no_session_it_did_not_open() {
        let login = login();
        let now = Instant::now();
        login.open(now);

        assert_eq!(login.resume("", now), None);
        assert_eq!(login.resume(&"0".repeat(64), now), None);
    }

    #[test]
    fn ends_a_session_left_unused_for_a_week() {
        let login = login();
        let now = Instant::now();
        let token = login.open(now);

        let nearly_a_week = days(6) + Duration::from_secs(24 * 60 * 60 - 1);
        assert!(login.resume(&token, now + nearly_a_week).is_some());
        let token = login.open(now);
        assert_eq!(login.resume(&token, now + days(7)), None);
        // And it is gone, not only refused that once.
        assert_eq!(login.resume(&token, now), None);
    }

    #[test]
    fn keeps_a_session_open_for_as_long_as_it_is_used() {
        let login = login();
        let now = Instant::now();
        let token = login.open(now);

        for day in [6, 12, 18] {
            assert!(login.resume(&token, now + days(day)).is_some(), "{day}");
        }
        assert_eq!(login.resume(&token, now + days(18 + 7)), None);
    }

    #[test]
    fn sends_the_cookie_of_a_session_in_use_again_once_a_day() {
        let login = login();
        let now = Instant::now();
        let token = login.open(now);
        let hours = Duration::from_hours;

        assert_eq!(login.resume(&token, now + hours(23)), Some(false));
        assert_eq!(login.resume(&token, now + hours(24)), Some(true));
        assert_eq!(login.resume(&token, now + hours(25)), Some(false));
        assert_eq!(login.resume(&token, now + hours(48)), Some(true));
    }

    #[test]
    fn forgets_a_session_logged_out_of() {
        let login = login();
        let now = Instant::now();
        let token = login.open(now);
        let other = login.open(now);

        login.forget(&token);

        assert_eq!(login.resume(&token, now), None);
        assert!(login.resume(&other, now).is_some());
    }

    #[test]
    fn keeps_no_more_sessions_than_it_is_meant_to() {
        let login = login();
        let now = Instant::now();
        let second = |second: usize| Duration::from_secs(u64::try_from(second).unwrap());
        let tokens: Vec<String> = (0..MAX_SESSIONS)
            .map(|at| login.open(now + second(at)))
            .collect();
        let later = now + second(MAX_SESSIONS);
        // The first one opened is used, so the second is the idlest.
        assert!(login.resume(&tokens[0], later).is_some());

        let newest = login.open(later);

        assert_eq!(locked(&login.sessions).len(), MAX_SESSIONS);
        assert_eq!(login.resume(&tokens[1], later), None);
        for kept in [&tokens[0], &tokens[2], &newest] {
            assert!(login.resume(kept, later).is_some());
        }
    }

    #[test]
    fn makes_room_for_a_session_by_dropping_those_that_ended() {
        let login = login();
        let now = Instant::now();
        for _ in 0..MAX_SESSIONS {
            login.open(now);
        }

        login.open(now + days(8));

        assert_eq!(locked(&login.sessions).len(), 1);
    }

    #[test]
    fn takes_the_password_and_refuses_any_other() {
        let login = login();
        let now = Instant::now();

        assert!(login.check(PASSWORD.as_bytes(), now).is_ok());
        assert!(matches!(
            login.check(b"correct horsf", now),
            Err(ApiError::WrongPassword)
        ));
    }

    #[test]
    fn looks_at_no_password_after_too_many_wrong_ones() {
        let login = login();
        let now = Instant::now();
        let second = |second: usize| Duration::from_secs(u64::try_from(second).unwrap());
        for guess in 0..MAX_WRONG_GUESSES {
            assert!(matches!(
                login.check(b"a wrong guess", now + second(guess)),
                Err(ApiError::WrongPassword)
            ));
        }
        let then = now + second(MAX_WRONG_GUESSES);

        // Not even the right one: being told so would be an answer.
        assert!(matches!(
            login.check(PASSWORD.as_bytes(), then),
            Err(ApiError::TooManyGuesses(50))
        ));
        assert_eq!(locked(&login.wrong_guesses).len(), MAX_WRONG_GUESSES);
    }

    #[test]
    fn looks_at_passwords_again_once_a_wrong_one_is_a_minute_old() {
        let login = login();
        let now = Instant::now();
        for _ in 0..MAX_WRONG_GUESSES {
            let _ = login.check(b"a wrong guess", now);
        }
        let before = now + Duration::from_millis(59_999);

        assert!(matches!(
            login.check(PASSWORD.as_bytes(), before),
            Err(ApiError::TooManyGuesses(1))
        ));
        assert!(
            login
                .check(PASSWORD.as_bytes(), now + GUESSES_COUNTED_FOR)
                .is_ok()
        );
    }

    #[test]
    fn counts_no_right_password_against_the_next_ones() {
        let login = login();
        let now = Instant::now();

        for _ in 0..MAX_WRONG_GUESSES * 3 {
            assert!(login.check(PASSWORD.as_bytes(), now).is_ok());
        }
    }

    #[test]
    fn asks_nothing_of_anybody_without_a_password() {
        let login = Login::new(None);

        assert!(!login.is_asked());
        assert!(login.check(b"anything", Instant::now()).is_ok());
    }

    #[test]
    fn admits_a_request_carrying_a_sessions_cookie() {
        let login = login();
        let now = Instant::now();
        let token = login.open(now);
        let carrying = headers(&[
            ("host", "localhost:8080"),
            ("cookie", &format!("theme=dark; grs_session_8080={token}")),
        ]);

        assert!(matches!(
            login.admit(&carrying, &uri(), now),
            Ok(Admitted::Session { cookie: None })
        ));
    }

    #[test]
    fn sends_the_cookie_again_to_a_request_that_finds_it_due() {
        let login = login();
        let now = Instant::now();
        let token = login.open(now);
        let carrying = headers(&[
            ("host", "localhost:8080"),
            ("cookie", &format!("grs_session_8080={token}")),
        ]);

        let Ok(Admitted::Session {
            cookie: Some(cookie),
        }) = login.admit(&carrying, &uri(), now + days(1))
        else {
            panic!("the cookie was due");
        };

        assert_eq!(
            cookie.as_bytes(),
            format!("grs_session_8080={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=604800")
                .as_bytes()
        );
    }

    #[test]
    fn admits_a_request_giving_the_password_as_a_bearer_token() {
        let login = login();
        let now = Instant::now();

        for authorization in ["Bearer correct horse", "bearer   correct horse"] {
            assert!(
                matches!(
                    login.admit(&headers(&[("authorization", authorization)]), &uri(), now),
                    Ok(Admitted::Password)
                ),
                "{authorization}"
            );
        }
    }

    #[test]
    fn refuses_a_request_showing_nothing_or_something_wrong() {
        let login = login();
        let now = Instant::now();
        login.open(now);

        for (shown, wrong_password) in [
            (headers(&[]), false),
            (headers(&[("cookie", "grs_session=")]), false),
            (
                headers(&[("cookie", &format!("grs_session={}", "0".repeat(64)))]),
                false,
            ),
            // The password as a cookie, or by another scheme, is not it.
            (headers(&[("cookie", "grs_session=correct horse")]), false),
            (headers(&[("authorization", "Basic correct horse")]), false),
            (headers(&[("authorization", "Bearer")]), false),
            (headers(&[("authorization", "Bearer correct")]), true),
            (headers(&[("authorization", "Bearer ")]), true),
        ] {
            let refused = login.admit(&shown, &uri(), now);
            if wrong_password {
                assert!(matches!(refused, Err(ApiError::WrongPassword)), "{shown:?}");
            } else {
                assert!(matches!(refused, Err(ApiError::NotLoggedIn)), "{shown:?}");
            }
        }
    }

    #[test]
    fn counts_no_stale_cookie_as_a_wrong_password() {
        let login = login();
        let now = Instant::now();
        let stale = headers(&[("cookie", &format!("grs_session={}", "0".repeat(64)))]);

        for _ in 0..MAX_WRONG_GUESSES * 2 {
            assert!(matches!(
                login.admit(&stale, &uri(), now),
                Err(ApiError::NotLoggedIn)
            ));
        }
        assert!(login.check(PASSWORD.as_bytes(), now).is_ok());
    }

    #[test]
    fn guards_everything_under_the_api_but_health_and_the_session() {
        for (method, path) in [
            (Method::GET, "/api/runners"),
            (Method::POST, "/api/runners"),
            (Method::GET, "/api/images"),
            (Method::GET, "/api/runners/67e55044/logs/stream"),
            (Method::GET, "/api/nothing-here"),
            (Method::GET, "/api"),
            (Method::GET, "/api/"),
            (Method::GET, "/api/health/"),
            (Method::GET, "/api/health/deep"),
            (Method::POST, "/api/health"),
            (Method::GET, "/api/session/"),
            (Method::GET, "/api/sessions"),
        ] {
            assert!(guarded(&method, path), "{method} {path}");
        }
        for (method, path) in [
            (Method::GET, "/api/health"),
            (Method::GET, "/api/session"),
            (Method::POST, "/api/session"),
            (Method::DELETE, "/api/session"),
            (Method::GET, "/"),
            (Method::GET, "/assets/app.js"),
            (Method::GET, "/apiary"),
            (Method::GET, "/runners/67e55044"),
        ] {
            assert!(!guarded(&method, path), "{method} {path}");
        }
    }

    #[test]
    fn names_the_cookie_for_the_port_the_panel_is_reached_on() {
        for (host, name) in [
            ("localhost:8080", "grs_session_8080"),
            ("127.0.0.1:18091", "grs_session_18091"),
            ("[::1]:8080", "grs_session_8080"),
            ("runners.example.com", "grs_session"),
            ("[::1]", "grs_session"),
            ("localhost:", "grs_session"),
            ("localhost:http", "grs_session"),
        ] {
            assert_eq!(cookie_name(&headers(&[("host", host)]), &uri()), name);
        }
        assert_eq!(cookie_name(&headers(&[]), &uri()), "grs_session");
        assert_eq!(
            cookie_name(
                &headers(&[]),
                &Uri::from_static("http://localhost:9000/api/runners")
            ),
            "grs_session_9000"
        );
    }

    #[test]
    fn reads_its_cookie_among_the_others_a_request_carries() {
        let carried = headers(&[
            ("cookie", "theme=dark; grs_session_8080=first"),
            ("cookie", "grs_session_9000=second;grs_session=third"),
        ]);

        for (name, value) in [
            ("grs_session_8080", Some("first")),
            ("grs_session_9000", Some("second")),
            ("grs_session", Some("third")),
            ("grs_session_1", None),
            ("theme", Some("dark")),
        ] {
            assert_eq!(cookie_value(&carried, name).as_deref(), value, "{name}");
        }
        assert_eq!(cookie_value(&headers(&[]), "grs_session"), None);
    }

    #[test]
    fn writes_a_cookie_scripts_and_other_sites_cannot_use() {
        let plain = cookie("grs_session", "token", SESSION_LIFE, false);
        let secure = cookie("grs_session", "token", SESSION_LIFE, true);
        let cleared = cookie("grs_session", "", Duration::ZERO, false);

        assert_eq!(
            plain.as_bytes(),
            b"grs_session=token; HttpOnly; SameSite=Strict; Path=/; Max-Age=604800"
        );
        assert_eq!(
            secure.as_bytes(),
            b"grs_session=token; HttpOnly; SameSite=Strict; Path=/; Max-Age=604800; Secure"
        );
        assert_eq!(
            cleared.as_bytes(),
            b"grs_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0"
        );
        assert_eq!(format!("{plain:?}"), "Sensitive");
    }

    #[test]
    fn takes_a_proxys_word_for_a_request_that_came_over_https() {
        for (protocol, https) in [
            ("https", true),
            ("HTTPS", true),
            ("https, http", true),
            ("http", false),
            ("http, https", false),
            ("", false),
        ] {
            assert_eq!(
                is_https(&headers(&[("x-forwarded-proto", protocol)])),
                https,
                "{protocol}"
            );
        }
        assert!(!is_https(&headers(&[])));
    }
}
