//! What a runner logs: the lines the runner, and the jobs it runs, write
//! to their output.

use std::fmt;

use crate::{InvalidValue, LogTime};

/// How many of a runner's latest log lines to read: a bounded number, so
/// that reading a log never means reading all of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LogTail(u32);

impl LogTail {
    /// How many lines are read unless more or fewer are asked for.
    pub const DEFAULT_LINES: u32 = 200;
    /// The most lines that may be read at once.
    pub const MAX_LINES: u32 = 5000;

    /// The last `lines` lines.
    ///
    /// # Errors
    ///
    /// When `lines` is 0, or more than [`LogTail::MAX_LINES`].
    pub fn new(lines: u32) -> Result<Self, InvalidValue> {
        if lines == 0 {
            return Err(invalid("it is 0; at least one line is read"));
        }
        if lines > Self::MAX_LINES {
            return Err(invalid(format!(
                "it is more than the {} lines that may be read at once",
                Self::MAX_LINES
            )));
        }
        Ok(Self(lines))
    }

    /// Reads a number of lines, written in digits. Spaces around it are
    /// ignored.
    ///
    /// # Errors
    ///
    /// When it is not a whole number, or [`LogTail::new`] refuses it.
    pub fn parse(value: &str) -> Result<Self, InvalidValue> {
        let value = value.trim();
        if value.is_empty() || !value.chars().all(|c| c.is_ascii_digit()) {
            return Err(invalid(format!("`{value}` is not a number of lines")));
        }
        Self::new(value.parse().unwrap_or(u32::MAX))
    }

    pub fn lines(self) -> u32 {
        self.0
    }
}

impl Default for LogTail {
    fn default() -> Self {
        Self(Self::DEFAULT_LINES)
    }
}

/// Which output a line was written to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogStream {
    /// The standard output.
    Out,
    /// The standard error.
    Err,
}

impl LogStream {
    /// `stdout` or `stderr`.
    pub fn as_str(self) -> &'static str {
        match self {
            LogStream::Out => "stdout",
            LogStream::Err => "stderr",
        }
    }
}

/// One line of a runner's log, without its line break, and when it was
/// logged if the engine says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    stream: LogStream,
    text: String,
    time: Option<LogTime>,
}

impl LogLine {
    /// A line of no known time.
    pub fn new(stream: LogStream, text: impl Into<String>) -> Self {
        Self {
            stream,
            text: text.into(),
            time: None,
        }
    }

    /// The line, logged at `time`.
    #[must_use]
    pub fn with_time(mut self, time: LogTime) -> Self {
        self.time = Some(time);
        self
    }

    pub fn stream(&self) -> LogStream {
        self.stream
    }

    /// The text as the runner wrote it, with nothing of the engine's
    /// added: its time is [`LogLine::time`].
    pub fn text(&self) -> &str {
        &self.text
    }

    /// When the line was logged, as the engine recorded it; `None` when
    /// the engine records no time, or did not give one for this line.
    pub fn time(&self) -> Option<LogTime> {
        self.time
    }
}

/// Where a reader of a runner's log has got to: the time of the last line
/// it has, and how many lines of that very time it has, which is one
/// unless the engine logged several within a nanosecond.
///
/// Following the log again from it gives the lines after it and none of
/// those before, which is how a reader whose connection dropped, or who
/// follows a runner started again, picks up where it was without being
/// given a line twice. Written as the time, then `/` and the count when
/// that is more than one: `2026-11-10T07:07:20.123456789Z/2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogCursor {
    time: LogTime,
    lines: u32,
}

impl LogCursor {
    /// Past the first line logged at `time`.
    pub fn new(time: LogTime) -> Self {
        Self { time, lines: 1 }
    }

    /// Past the next line, logged at `time`: one more line of the same
    /// time, or the first of another.
    #[must_use]
    pub fn next(self, time: LogTime) -> Self {
        if time == self.time {
            Self {
                time,
                lines: self.lines.saturating_add(1),
            }
        } else {
            Self::new(time)
        }
    }

    /// When the last line the reader has was logged.
    pub fn time(self) -> LogTime {
        self.time
    }

    /// How many lines logged at [`LogCursor::time`] the reader has.
    pub fn lines(self) -> u32 {
        self.lines
    }

    /// Reads a cursor as it is written.
    ///
    /// # Errors
    ///
    /// When it is not a time, or one followed by `/` and a count of at
    /// least one.
    pub fn parse(value: &str) -> Result<Self, InvalidValue> {
        let refused = || {
            InvalidValue::new(
                "after",
                format!("`{value}` is not where a reader of a log got to"),
            )
        };
        let (time, lines) = match value.split_once('/') {
            Some((time, lines))
                if !lines.is_empty() && lines.bytes().all(|c| c.is_ascii_digit()) =>
            {
                (time, lines.parse().map_err(|_| refused())?)
            }
            Some(_) => return Err(refused()),
            None => (value, 1),
        };
        if lines == 0 {
            return Err(refused());
        }
        let time = LogTime::parse(time).map_err(|_| refused())?;
        Ok(Self { time, lines })
    }
}

impl fmt::Display for LogCursor {
    /// As [`LogCursor::parse`] reads it, the time to the nanosecond.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.time)?;
        if self.lines > 1 {
            write!(f, "/{}", self.lines)?;
        }
        Ok(())
    }
}

fn invalid(reason: impl Into<String>) -> InvalidValue {
    InvalidValue::new("lines", reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_last_200_lines_unless_told_otherwise() {
        assert_eq!(LogTail::default().lines(), 200);
    }

    #[test]
    fn reads_as_many_lines_as_asked_up_to_the_most_allowed() {
        assert_eq!(LogTail::parse("1").unwrap().lines(), 1);
        assert_eq!(LogTail::parse(" 50 ").unwrap().lines(), 50);
        assert_eq!(LogTail::parse("5000").unwrap().lines(), 5000);
    }

    #[test]
    fn refuses_to_read_no_lines_or_too_many() {
        assert_eq!(
            LogTail::parse("0").unwrap_err().reason(),
            "it is 0; at least one line is read"
        );
        for value in ["5001", "99999999999"] {
            assert_eq!(
                LogTail::parse(value).unwrap_err().reason(),
                "it is more than the 5000 lines that may be read at once",
                "{value}"
            );
        }
    }

    #[test]
    fn refuses_what_is_not_a_number_of_lines() {
        for value in ["", "all", "-1", "1.5", "+3"] {
            let error = LogTail::parse(value).unwrap_err();
            assert_eq!(error.field(), "lines");
            assert_eq!(
                error.reason(),
                format!("`{}` is not a number of lines", value.trim())
            );
        }
    }

    #[test]
    fn names_each_output_as_a_terminal_does() {
        assert_eq!(LogStream::Out.as_str(), "stdout");
        assert_eq!(LogStream::Err.as_str(), "stderr");
    }

    #[test]
    fn holds_a_line_and_the_output_it_was_written_to() {
        let line = LogLine::new(LogStream::Err, "Http response code: NotFound");

        assert_eq!(line.stream(), LogStream::Err);
        assert_eq!(line.text(), "Http response code: NotFound");
        assert_eq!(line.time(), None);
    }

    #[test]
    fn holds_when_a_line_was_logged_apart_from_its_text() {
        let time = LogTime::parse("2026-11-10T07:07:20.123456789Z").unwrap();

        let line = LogLine::new(LogStream::Out, "Listening for Jobs").with_time(time);

        assert_eq!(line.text(), "Listening for Jobs");
        assert_eq!(line.time(), Some(time));
        assert_ne!(line, LogLine::new(LogStream::Out, "Listening for Jobs"));
    }

    fn time(value: &str) -> LogTime {
        LogTime::parse(value).unwrap()
    }

    #[test]
    fn counts_the_lines_a_reader_has_of_the_time_it_got_to() {
        let first = time("2026-11-10T07:07:20.123456789Z");
        let later = time("2026-11-10T07:07:20.123456790Z");

        let cursor = LogCursor::new(first).next(first);
        assert_eq!((cursor.time(), cursor.lines()), (first, 2));
        let cursor = cursor.next(later);
        assert_eq!((cursor.time(), cursor.lines()), (later, 1));
    }

    #[test]
    fn writes_where_a_reader_got_to_as_the_time_and_any_count_past_one() {
        let at = time("2026-11-10T08:07:20.5+01:00");

        assert_eq!(
            LogCursor::new(at).to_string(),
            "2026-11-10T07:07:20.500000000Z"
        );
        assert_eq!(
            LogCursor::new(at).next(at).next(at).to_string(),
            "2026-11-10T07:07:20.500000000Z/3"
        );
    }

    #[test]
    fn reads_back_where_a_reader_got_to() {
        let at = time("2026-11-10T07:07:20.123456789Z");
        for cursor in [LogCursor::new(at), LogCursor::new(at).next(at)] {
            assert_eq!(LogCursor::parse(&cursor.to_string()), Ok(cursor));
        }
        assert_eq!(
            LogCursor::parse("2026-11-10T07:07:20.123456789Z/1"),
            Ok(LogCursor::new(at))
        );
    }

    #[test]
    fn refuses_what_is_not_where_a_reader_got_to() {
        for value in [
            "",
            "42",
            "2026-11-10T07:07:20Z/",
            "2026-11-10T07:07:20Z/0",
            "2026-11-10T07:07:20Z/-1",
            "2026-11-10T07:07:20Z/two",
            "2026-11-10T07:07:20Z/99999999999",
            "2026-11-10T07:07:20Z/2/3",
        ] {
            let error = LogCursor::parse(value).unwrap_err();
            assert_eq!(error.field(), "after", "{value}");
            assert_eq!(
                error.reason(),
                format!("`{value}` is not where a reader of a log got to")
            );
        }
    }
}
