//! A runner's log as it is logged: an answer that is not one JSON
//! document, but goes on for as long as the log does.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::stream::{self, Stream, StreamExt};
use swarm_application::{FollowedLine, FollowedLines, RunnerService};
use swarm_domain::LogCursor;

use crate::Shutdown;
use crate::api::runner_id;
use crate::dto::{FollowQuery, LogLineResponse};
use crate::error::ApiError;

/// How long a followed log that logs nothing goes without being sent
/// anything: a comment then tells whatever is between, a proxy for one,
/// that the connection is not idle.
const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// How long a client whose connection dropped waits before it follows
/// again, as the browser's `EventSource` is told.
const RETRY: Duration = Duration::from_secs(2);

/// A runner's log, followed, as server-sent events (see
/// [`events`]). Where the client got to, it says in the `after` query
/// parameter, or, following again after a dropped connection, in
/// `Last-Event-ID`, which is then where it is, whatever the address it
/// first followed says.
pub(crate) async fn follow(
    State(service): State<Arc<RunnerService>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    shutdown: Option<Extension<Shutdown>>,
    query: Result<Query<FollowQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(query) = query.map_err(|rejection| ApiError::Malformed(rejection.body_text()))?;
    let (tail, after) = query.into_parts()?;
    let after = match headers
        .get("last-event-id")
        .filter(|got_to| !got_to.is_empty())
    {
        Some(got_to) => Some(LogCursor::parse(&String::from_utf8_lossy(
            got_to.as_bytes(),
        ))?),
        None => after,
    };
    let lines = service.follow_logs(runner_id(&id)?, tail, after).await?;

    let stopping = shutdown.map_or_else(Shutdown::never, |Extension(shutdown)| shutdown);
    let events = events(lines)
        .take_until(stopping.requested())
        .map(Ok::<_, Infallible>);
    let keep_alive = KeepAlive::new().interval(KEEP_ALIVE).text("keep-alive");
    Ok((
        // nginx holds back what it passes on unless told not to, and the
        // lines would come in bursts.
        [(
            HeaderName::from_static("x-accel-buffering"),
            HeaderValue::from_static("no"),
        )],
        Sse::new(events).keep_alive(keep_alive),
    )
        .into_response())
}

/// The events of a log followed: `ready` at once, so the client knows the
/// log comes through; a `line` for each line, its data the line as the
/// API answers one, its id where a reader who has it got to; and `end`
/// once the runner stops. A failure to read the log ends them without
/// `end`, as a dropped connection would, so the client follows again.
fn events(lines: FollowedLines) -> impl Stream<Item = Event> + Send + 'static {
    enum Reading {
        Starting(FollowedLines),
        Lines(FollowedLines),
        Ended,
    }

    stream::unfold(Reading::Starting(lines), |reading| async move {
        match reading {
            Reading::Starting(lines) => {
                let ready = Event::default().event("ready").retry(RETRY).data("{}");
                Some((ready, Reading::Lines(lines)))
            }
            Reading::Lines(mut lines) => match lines.next().await {
                Some(Ok(line)) => Some((line_event(&line), Reading::Lines(lines))),
                Some(Err(error)) => {
                    tracing::warn!("stopped following a runner's log: {error}");
                    None
                }
                None => {
                    let end = Event::default()
                        .event("end")
                        .data(r#"{"reason":"stopped"}"#);
                    Some((end, Reading::Ended))
                }
            },
            Reading::Ended => None,
        }
    })
}

fn line_event(line: &FollowedLine) -> Event {
    let event = Event::default().event("line");
    let event = match line.cursor {
        Some(cursor) => event.id(cursor.to_string()),
        None => event,
    };
    let data = serde_json::to_string(&LogLineResponse::from(&line.line))
        .expect("a log line is written as JSON");
    event.data(data)
}
