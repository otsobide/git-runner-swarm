//! Following a runner's log: where a reader has got to with each line,
//! and picking up from there.

use futures_util::future;
use futures_util::stream::{BoxStream, StreamExt};
use swarm_domain::{LogCursor, LogLine};

use crate::RunnerError;
use crate::ports::LogLines;

/// A line of a runner's log, read while following it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowedLine {
    pub line: LogLine,
    /// Where a reader who has the line has got to; `None` for a line the
    /// runtime gave no time, which moves no reader on.
    pub cursor: Option<LogCursor>,
}

/// A runner's log, followed: its lines as they are logged, until the
/// runner stops.
pub type FollowedLines = BoxStream<'static, Result<FollowedLine, RunnerError>>;

/// `lines`, each with where a reader who has it has got to, and without
/// those a reader who got to `after` has: the lines logged before it, and
/// as many of those logged at its very time as it counts.
pub(crate) fn followed(lines: LogLines, after: Option<LogCursor>) -> FollowedLines {
    let mut place = Place {
        last: after,
        resuming: after,
        passed: 0,
    };
    lines
        .filter_map(move |read| {
            future::ready(match read {
                Ok(line) => place.of(line).map(Ok),
                Err(error) => Some(Err(error.into())),
            })
        })
        .boxed()
}

/// Where a reader has got to, line after line.
struct Place {
    /// Where it is, once it has the last line given.
    last: Option<LogCursor>,
    /// Where it was when it began following again, until a line after
    /// that is given.
    resuming: Option<LogCursor>,
    /// How many lines of the time it was at it has been passed again.
    passed: u32,
}

impl Place {
    /// The line, with where a reader who has it has got to, unless the
    /// reader had it already.
    fn of(&mut self, line: LogLine) -> Option<FollowedLine> {
        let Some(time) = line.time() else {
            return Some(FollowedLine { line, cursor: None });
        };
        if let Some(resuming) = self.resuming {
            if time < resuming.time() {
                return None;
            }
            if time == resuming.time() {
                self.passed += 1;
                if self.passed <= resuming.lines() {
                    return None;
                }
            }
            self.resuming = None;
        }
        let cursor = self
            .last
            .map_or_else(|| LogCursor::new(time), |last| last.next(time));
        self.last = Some(cursor);
        Some(FollowedLine {
            line,
            cursor: Some(cursor),
        })
    }
}
