//! A container's log as Docker sends it, read back into the lines the
//! container wrote.

use std::collections::VecDeque;

use bollard::container::LogOutput;
use bollard::errors::Error as DockerError;
use futures_util::stream::{self, BoxStream, Stream, StreamExt};
use swarm_domain::{LogLine, LogStream, LogTime};

/// The longest line put back together from parts: past it, what follows
/// is taken as a line of its own, so that a container writing without
/// ever breaking a line cannot have the panel hold all it writes.
const LONGEST_LINE: usize = 1024 * 1024;

/// How far into a frame the time Docker writes before it may end: its
/// 30 characters, and room for an engine writing an offset or more
/// digits.
const LONGEST_TIME: usize = 40;

/// Puts a container's log back into its lines, from the frames Docker
/// sends it in when asked for the time of each line.
///
/// Docker sends each line it logged as a frame of its output, made of the
/// time it logged the line, a space, and the line, break included. A line
/// longer than 16 KiB it logs in parts, sent as frames of their own, each
/// with the time of the first, and only the last with the break; parts of
/// a line on one output may come between lines of the other. A frame with
/// no time before it (an error of Docker's own, say) is taken as it is.
#[derive(Debug, Default)]
pub(crate) struct LineJoiner {
    out: Option<Partial>,
    err: Option<Partial>,
}

/// A line begun and not yet ended.
#[derive(Debug)]
struct Partial {
    time: Option<LogTime>,
    bytes: Vec<u8>,
}

impl LineJoiner {
    /// The lines `frame` ends, in the order they were written.
    pub(crate) fn push(&mut self, frame: &LogOutput) -> Vec<LogLine> {
        match frame {
            LogOutput::StdOut { message } | LogOutput::Console { message } => {
                self.push_bytes(LogStream::Out, message)
            }
            LogOutput::StdErr { message } => self.push_bytes(LogStream::Err, message),
            LogOutput::StdIn { .. } => Vec::new(),
        }
    }

    /// The lines begun and never ended, once the log has: the last a
    /// container wrote without a break, oldest first.
    pub(crate) fn finish(&mut self) -> Vec<LogLine> {
        let mut lines: Vec<LogLine> = [
            self.out.take().map(|line| line.into_line(LogStream::Out)),
            self.err.take().map(|line| line.into_line(LogStream::Err)),
        ]
        .into_iter()
        .flatten()
        .collect();
        lines.sort_by_key(LogLine::time);
        lines
    }

    fn push_bytes(&mut self, stream: LogStream, frame: &[u8]) -> Vec<LogLine> {
        let begun = match stream {
            LogStream::Out => &mut self.out,
            LogStream::Err => &mut self.err,
        };
        let (time, mut rest) = time_of(frame);
        // A part of a line begun earlier: the line keeps the time it was
        // begun at, which Docker gives every part alike.
        let mut line = begun.take().unwrap_or(Partial {
            time,
            bytes: Vec::new(),
        });
        let mut lines = Vec::new();
        while let Some(end) = rest.iter().position(|&c| c == b'\n') {
            line.bytes.extend_from_slice(&rest[..end]);
            lines.push(line.into_line(stream));
            // Docker sends a line a frame; an engine sending more than one
            // gives each its own time, or they share the frame's.
            let (next, after) = time_of(&rest[end + 1..]);
            line = Partial {
                time: next.or(time),
                bytes: Vec::new(),
            };
            rest = after;
        }
        line.bytes.extend_from_slice(rest);
        if line.bytes.len() >= LONGEST_LINE {
            lines.push(line.into_line(stream));
        } else if !line.bytes.is_empty() {
            *begun = Some(line);
        }
        lines
    }
}

impl Partial {
    /// The line, as text, any byte that is not UTF-8 replaced, and a
    /// carriage return ending it dropped.
    fn into_line(self, stream: LogStream) -> LogLine {
        let text = String::from_utf8_lossy(&self.bytes);
        let line = LogLine::new(stream, text.strip_suffix('\r').unwrap_or(&text));
        match self.time {
            Some(time) => line.with_time(time),
            None => line,
        }
    }
}

/// The time Docker wrote at the start of `frame`, and what follows it;
/// no time, and the whole frame, when it starts with none.
fn time_of(frame: &[u8]) -> (Option<LogTime>, &[u8]) {
    let time = frame
        .iter()
        .take(LONGEST_TIME)
        .position(|&c| c == b' ')
        .and_then(|space| {
            let time = std::str::from_utf8(&frame[..space]).ok()?;
            Some((LogTime::parse(time).ok()?, &frame[space + 1..]))
        });
    match time {
        Some((time, rest)) => (Some(time), rest),
        None => (None, frame),
    }
}

/// The lines in a log Docker sends as `frames`, each as soon as it ends,
/// then those it left unended. The first error ends them.
pub(crate) fn lines_of(
    frames: impl Stream<Item = Result<LogOutput, DockerError>> + Send + 'static,
) -> BoxStream<'static, Result<LogLine, DockerError>> {
    struct Reading {
        frames: BoxStream<'static, Result<LogOutput, DockerError>>,
        joiner: LineJoiner,
        ended: VecDeque<LogLine>,
        done: bool,
    }

    let reading = Reading {
        frames: frames.boxed(),
        joiner: LineJoiner::default(),
        ended: VecDeque::new(),
        done: false,
    };
    stream::unfold(reading, |mut reading| async move {
        loop {
            if let Some(line) = reading.ended.pop_front() {
                return Some((Ok(line), reading));
            }
            if reading.done {
                return None;
            }
            match reading.frames.next().await {
                Some(Ok(frame)) => {
                    let lines = reading.joiner.push(&frame);
                    reading.ended.extend(lines);
                }
                Some(Err(error)) => {
                    reading.done = true;
                    return Some((Err(error), reading));
                }
                None => {
                    reading.done = true;
                    let lines = reading.joiner.finish();
                    reading.ended.extend(lines);
                }
            }
        }
    })
    .boxed()
}

#[cfg(test)]
mod tests {
    use futures_util::TryStreamExt;

    use super::*;

    const TIME: &str = "2026-11-10T07:07:20.123456789Z";
    const LATER: &str = "2026-11-10T07:07:21.000000001Z";

    fn out(message: impl Into<Vec<u8>>) -> LogOutput {
        LogOutput::StdOut {
            message: message.into().into(),
        }
    }

    fn err(message: impl Into<Vec<u8>>) -> LogOutput {
        LogOutput::StdErr {
            message: message.into().into(),
        }
    }

    fn time(value: &str) -> LogTime {
        LogTime::parse(value).unwrap()
    }

    /// The lines of a whole log sent as `frames`.
    fn joined(frames: impl IntoIterator<Item = LogOutput>) -> Vec<LogLine> {
        let mut joiner = LineJoiner::default();
        let mut lines: Vec<LogLine> = frames
            .into_iter()
            .flat_map(|frame| joiner.push(&frame))
            .collect();
        lines.extend(joiner.finish());
        lines
    }

    fn texts(lines: &[LogLine]) -> Vec<&str> {
        lines.iter().map(LogLine::text).collect()
    }

    #[test]
    fn splits_what_a_container_wrote_into_lines() {
        let lines = joined([err(&b"first\r\nsecond\n\nfourth\n"[..])]);

        assert_eq!(texts(&lines), ["first", "second", "", "fourth"]);
        assert!(lines.iter().all(|line| line.stream() == LogStream::Err));
    }

    #[test]
    fn keeps_a_line_written_without_a_break_and_nothing_of_nothing() {
        assert_eq!(
            joined([out("Listening for Jobs")]),
            [LogLine::new(LogStream::Out, "Listening for Jobs")]
        );
        assert_eq!(joined([out("")]), []);
        assert_eq!(joined([out("\n")]), [LogLine::new(LogStream::Out, "")]);
    }

    #[test]
    fn reads_what_is_not_utf8_without_failing() {
        let lines = joined([out(&b"caf\xe9\n"[..])]);

        assert_eq!(lines[0].text(), "caf\u{fffd}");
    }

    #[test]
    fn reads_the_time_docker_writes_before_each_line_and_leaves_the_text_as_written() {
        let lines = joined([
            out(format!("{TIME} Listening for Jobs\n")),
            err(format!(
                "{LATER} 2026-11-10 07:07:21Z: the runner's own time\n"
            )),
            out(format!("{LATER} \n")),
        ]);

        assert_eq!(
            lines,
            [
                LogLine::new(LogStream::Out, "Listening for Jobs").with_time(time(TIME)),
                LogLine::new(
                    LogStream::Err,
                    "2026-11-10 07:07:21Z: the runner's own time"
                )
                .with_time(time(LATER)),
                LogLine::new(LogStream::Out, "").with_time(time(LATER)),
            ]
        );
    }

    #[test]
    fn takes_a_line_docker_gave_no_time_as_it_is() {
        let lines = joined([
            out("Error grabbing logs: invalid character\n"),
            out("2026-11-10T07:07:20 is not quite a time\n"),
        ]);

        assert_eq!(
            lines,
            [
                LogLine::new(LogStream::Out, "Error grabbing logs: invalid character"),
                LogLine::new(LogStream::Out, "2026-11-10T07:07:20 is not quite a time"),
            ]
        );
    }

    #[test]
    fn joins_a_line_docker_cut_in_parts_even_with_the_other_output_between_them() {
        let lines = joined([
            out(format!("{TIME} {}", "a".repeat(16_384))),
            err(format!("{LATER} meanwhile\n")),
            out(format!("{TIME} {}", "b".repeat(16_384))),
            out(format!("{TIME} ccc\n")),
            out(format!("{LATER} next\n")),
        ]);

        let long = format!("{}{}ccc", "a".repeat(16_384), "b".repeat(16_384));
        assert_eq!(
            lines,
            [
                LogLine::new(LogStream::Err, "meanwhile").with_time(time(LATER)),
                LogLine::new(LogStream::Out, long).with_time(time(TIME)),
                LogLine::new(LogStream::Out, "next").with_time(time(LATER)),
            ]
        );
    }

    #[test]
    fn joins_a_character_docker_cut_in_two() {
        let mut first = format!("{TIME} caf").into_bytes();
        first.push(0xc3);
        let mut second = format!("{TIME} ").into_bytes();
        second.extend_from_slice(b"\xa9\n");

        assert_eq!(joined([out(first), out(second)])[0].text(), "café");
    }

    #[test]
    fn cuts_a_line_longer_than_it_holds_into_lines_of_their_own() {
        let part = format!("{TIME} {}", "x".repeat(16_384));
        let parts = std::iter::repeat_n(out(part), 100);

        let lines = joined(parts);

        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text().len(), LONGEST_LINE);
        assert_eq!(lines[1].text().len(), 100 * 16_384 - LONGEST_LINE);
        assert!(lines.iter().all(|line| line.time() == Some(time(TIME))));
    }

    #[test]
    fn ends_the_lines_left_unended_oldest_first() {
        let lines = joined([
            out(format!("{LATER} last words")),
            err(format!("{TIME} earlier words")),
        ]);

        assert_eq!(texts(&lines), ["earlier words", "last words"]);
    }

    #[tokio::test]
    async fn reads_the_lines_of_a_stream_of_frames_as_they_end() {
        let frames = stream::iter([
            Ok(out(format!("{TIME} one\n{TIME} tw"))),
            Ok(out("o\nthree")),
        ]);

        let lines: Vec<LogLine> = lines_of(frames).try_collect().await.unwrap();

        assert_eq!(texts(&lines), ["one", "two", "three"]);
        assert_eq!(lines[1].time(), Some(time(TIME)));
    }

    #[tokio::test]
    async fn ends_the_lines_at_the_first_error() {
        let frames = stream::iter([
            Ok(out(format!("{TIME} one\n"))),
            Err(DockerError::RequestTimeoutError),
            Ok(out(format!("{TIME} never\n"))),
        ]);

        let read: Vec<Result<LogLine, DockerError>> = lines_of(frames).collect().await;

        assert_eq!(read.len(), 2);
        assert!(matches!(read[1], Err(DockerError::RequestTimeoutError)));
    }
}
