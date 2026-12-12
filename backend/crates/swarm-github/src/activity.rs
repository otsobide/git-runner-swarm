//! What GitHub's Actions runner says it is doing, in what it writes to
//! its output: the one place in the backend that knows the runner's
//! words.
//!
//! The runner writes a line when it starts listening, one when it takes
//! a job and one when the job is done, each after the time, in UTC:
//!
//! ```text
//! 2026-11-10 07:07:20Z: Listening for Jobs
//! 2026-11-10 07:09:02Z: Running job: build
//! 2026-11-10 07:11:47Z: Job build completed with result: Succeeded
//! ```
//!
//! Told to stop, it writes `Exiting...`, and the script that keeps it
//! running (`run.sh`) writes `Exiting runner...`, or `Restarting
//! runner...` when it starts it again. After any of those the runner
//! runs no job, whatever it last said of one.
//!
//! That is all a runner writes, unless it is told to print its
//! diagnostic log too (`ACTIONS_RUNNER_PRINT_LOG_TO_STDOUT`), which
//! GitHub's image tells it to. Then every line of that log is in its
//! output as well, each after what wrote it, the time and a level:
//!
//! ```text
//! [RUNNER 2026-11-10 07:10:02Z INFO JobDispatcher] Successfully renew job 9d1f…
//! [WORKER 2026-11-10 07:10:08Z INFO HostContext] Well known directory 'Work': '/home/runner/_work'
//! ```
//!
//! The worker is the program that runs one job, and it writes thousands
//! of lines to a job: the line that named the job is soon far behind
//! them. So a worker's line is read too, for what it tells by being
//! there: a job is being run, whose name, if no line in sight gives it,
//! is not known.
//!
//! These are the words of runner 2.338, read in its own files and in
//! what real runners logged. Nothing promises they will stay, so a line
//! counts only when it is written as above, and every other line is
//! passed over: a runner that changed its words is one whose job cannot
//! be told, not one told wrong.

use swarm_application::ports::RunnerActivity;
use swarm_domain::{JobName, LogLine};

/// What the runner writes before a job's name when it takes the job.
const TOOK_JOB: &str = "Running job: ";

/// What the runner writes around a job's name when the job is done,
/// before how it ended: `Job build completed with result: Succeeded`.
const JOB_DONE: (&str, &str) = ("Job ", " completed with result: ");

/// The lines after which the runner runs no job: it waits for one, was
/// told to stop, or has ended and is, or is not, started again.
const NO_JOB: [&str; 4] = [
    "Listening for Jobs",
    "Exiting...",
    "Exiting runner...",
    "Restarting runner...",
];

/// What a line of the diagnostic log starts with when the worker, the
/// program that runs a job, wrote it; the time follows.
const WORKER: &str = "[WORKER ";

/// A time as the runner writes one, every digit written as `0`.
const TIME: &[u8] = b"0000-00-00 00:00:00Z";

/// What one line tells of what the runner is doing.
enum Said {
    /// The runner took this job.
    TookJob(JobName),
    /// The runner runs no job from here on.
    NoJob,
    /// A job was being run when the line was written.
    AtWork,
}

/// What the runner is doing, as `log` says: the latest lines it wrote,
/// oldest first. The last line that tells decides, and the output a line
/// was written to makes no difference.
///
/// When that line is the worker's, a job is being run, and the line
/// that named it is looked for before it: found, unless the runner said
/// since that it ran no job (the worker is then at one the runner has
/// yet to name), it names the job.
pub(crate) fn read(log: &[LogLine]) -> RunnerActivity {
    let mut at_work = false;
    for line in log.iter().rev() {
        match said(line.text()) {
            Some(Said::TookJob(job)) => return RunnerActivity::Running(Some(job)),
            Some(Said::NoJob) if at_work => break,
            Some(Said::NoJob) => return RunnerActivity::Idle,
            Some(Said::AtWork) => at_work = true,
            None => {}
        }
    }
    if at_work {
        RunnerActivity::Running(None)
    } else {
        RunnerActivity::FurtherBack
    }
}

/// What one line tells of what the runner is doing, if anything.
fn said(line: &str) -> Option<Said> {
    let line = line.trim_end();
    if after_time(line.strip_prefix(WORKER).unwrap_or_default()).is_some_and(is_diagnostic) {
        return Some(Said::AtWork);
    }
    let line = after_time(line)
        .and_then(|rest| rest.strip_prefix(": "))
        .unwrap_or(line);
    if let Some(name) = line.strip_prefix(TOOK_JOB) {
        return job_name(name).map(Said::TookJob);
    }
    let done = line
        .strip_prefix(JOB_DONE.0)
        .is_some_and(|rest| rest.contains(JOB_DONE.1));
    (done || NO_JOB.contains(&line)).then_some(Said::NoJob)
}

/// What follows the time `text` starts with, `2026-11-10 07:09:02Z`, if
/// it starts with one.
fn after_time(text: &str) -> Option<&str> {
    let timed = text.len() >= TIME.len()
        && TIME
            .iter()
            .zip(text.bytes())
            .all(|(&shape, byte)| match shape {
                b'0' => byte.is_ascii_digit(),
                _ => byte == shape,
            });
    // Every byte of a time is ASCII, so the text can be cut after it.
    timed.then(|| &text[TIME.len()..])
}

/// Whether what follows the time in a line of the diagnostic log is the
/// rest of one: a level, then what wrote the line, closed by `]`.
fn is_diagnostic(rest: &str) -> bool {
    rest.starts_with(' ') && rest.contains(']')
}

/// The name the runner wrote for a job, made to fit a [`JobName`]:
/// control characters become spaces, and a name longer than a `JobName`
/// may be is cut short, ending in `…`. `None` when nothing is left of it,
/// which is no line the runner writes.
fn job_name(written: &str) -> Option<JobName> {
    let name: String = written
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let name = name.trim();
    if name.chars().count() <= JobName::MAX_LENGTH {
        return JobName::new(name).ok();
    }
    let kept: String = name.chars().take(JobName::MAX_LENGTH - 1).collect();
    JobName::new(format!("{}…", kept.trim_end())).ok()
}

#[cfg(test)]
mod tests {
    use swarm_domain::LogStream;

    use super::*;

    /// What a runner writes as it registers, before it listens.
    const REGISTERING: [&str; 9] = [
        "# Authentication",
        "",
        "√ Connected to GitHub",
        "",
        "# Runner Registration",
        "",
        "√ Runner successfully added",
        "√ Runner connection is good",
        "√ Settings Saved.",
    ];

    /// What a runner writes each time it starts, once it is registered.
    const STARTING: [&str; 4] = [
        "√ Connected to GitHub",
        "",
        "Current runner version: '2.338.2'",
        "2026-11-10 07:07:20Z: Listening for Jobs",
    ];

    fn written(lines: &[&str]) -> Vec<LogLine> {
        lines
            .iter()
            .map(|line| LogLine::new(LogStream::Out, *line))
            .collect()
    }

    fn running(job: &str) -> RunnerActivity {
        RunnerActivity::Running(Some(JobName::new(job).unwrap()))
    }

    /// A job run to its end, as a runner told to print its diagnostic log
    /// writes it: the worker's first lines, the job named, the worker at
    /// it, and the job done.
    const TRACED_JOB: [&str; 12] = [
        "[RUNNER 2026-11-10 07:09:01Z INFO JobDispatcher] Job request 4f0c received.",
        "[WORKER 2026-11-10 07:09:02Z INFO HostContext] Well known directory 'Bin': '/home/runner/bin'",
        "[WORKER 2026-11-10 07:09:02Z INFO Worker] Job message received.",
        "[RUNNER 2026-11-10 07:09:02Z INFO Terminal] WRITE LINE: 2026-11-10 07:09:02Z: Running job: build",
        "2026-11-10 07:09:02Z: Running job: build",
        "[WORKER 2026-11-10 07:09:03Z INFO JobRunner] Job ID 4f0c",
        "[WORKER 2026-11-10 07:09:12Z INFO HostContext] Well known directory 'Work': '/home/runner/_work'",
        "[RUNNER 2026-11-10 07:10:02Z INFO JobDispatcher] Successfully renew job 4f0c, job is valid till 11/10/2026 07:20:02",
        "[WORKER 2026-11-10 07:11:46Z INFO JobRunner] Raising job completed against run service",
        "[RUNNER 2026-11-10 07:11:47Z INFO JobDispatcher] finish job request for job 4f0c with result: Succeeded",
        "[RUNNER 2026-11-10 07:11:47Z INFO Terminal] WRITE LINE: 2026-11-10 07:11:47Z: Job build completed with result: Succeeded",
        "2026-11-10 07:11:47Z: Job build completed with result: Succeeded",
    ];

    /// What a runner printing its diagnostic log writes while it waits.
    const TRACED_WAITING: [&str; 2] = [
        "[RUNNER 2026-11-10 07:11:47Z INFO JobNotification] Entering JobCompleted Notification",
        "[RUNNER 2026-11-10 07:12:40Z INFO BrokerMessageListener] No message retrieved within last 50 seconds.",
    ];

    /// What is read in `lines`, written after the runner started.
    fn read_after_starting(lines: &[&str]) -> RunnerActivity {
        read(&written(&[&STARTING[..], lines].concat()))
    }

    #[test]
    fn reads_what_the_runner_last_said_of_a_job() {
        let cases: [(&str, &[&str], RunnerActivity); 9] = [
            ("it never took a job", &[], RunnerActivity::Idle),
            (
                "it is running one",
                &["2026-11-10 07:09:02Z: Running job: build"],
                running("build"),
            ),
            (
                "it finished one, and waits",
                &[
                    "2026-11-10 07:09:02Z: Running job: build",
                    "2026-11-10 07:11:47Z: Job build completed with result: Succeeded",
                ],
                RunnerActivity::Idle,
            ),
            (
                "its job failed, and it waits",
                &[
                    "2026-11-10 07:09:02Z: Running job: build",
                    "2026-11-10 07:11:47Z: Job build completed with result: Failed",
                ],
                RunnerActivity::Idle,
            ),
            (
                "it finished one, and is running the next",
                &[
                    "2026-11-10 07:09:02Z: Running job: build",
                    "2026-11-10 07:11:47Z: Job build completed with result: Succeeded",
                    "2026-11-10 07:11:49Z: Running job: deploy",
                ],
                running("deploy"),
            ),
            (
                "it lost GitHub and found it again, in the middle of a job",
                &[
                    "2026-11-10 07:09:02Z: Running job: build",
                    "2026-11-10 07:10:11Z: Runner connect error: Connection refused. Retrying until reconnected.",
                    "2026-11-10 07:10:40Z: Runner reconnected.",
                ],
                running("build"),
            ),
            (
                "it was told to stop in the middle of a job",
                &["2026-11-10 07:09:02Z: Running job: build", "Exiting..."],
                RunnerActivity::Idle,
            ),
            (
                "it was stopped in the middle of a job",
                &[
                    "2026-11-10 07:09:02Z: Running job: build",
                    "Runner listener exit with 0 return code, stop the service, no retry needed.",
                    "Exiting runner...",
                ],
                RunnerActivity::Idle,
            ),
            (
                "it failed in the middle of a job, and is being started again",
                &[
                    "2026-11-10 07:09:02Z: Running job: build",
                    "Runner listener exit with retryable error, re-launch runner in 5 seconds.",
                    "Restarting runner...",
                ],
                RunnerActivity::Idle,
            ),
        ];

        for (when, lines, expected) in cases {
            assert_eq!(read_after_starting(lines), expected, "{when}");
        }
    }

    #[test]
    fn reads_a_jobs_name_whatever_its_workflow_calls_it() {
        for name in [
            "Build and test",
            "deploy: production",
            "test (ubuntu-24.04, 22)",
            "release / publish (linux/arm64): image",
            "déploiement",
            "Listening for Jobs",
            "Job build completed with result: Succeeded",
        ] {
            let taken = format!("2026-11-10 07:09:02Z: Running job: {name}");
            let done = format!("2026-11-10 07:11:47Z: Job {name} completed with result: Succeeded");

            assert_eq!(read_after_starting(&[&taken]), running(name), "{name}");
            assert_eq!(
                read_after_starting(&[&taken, &done]),
                RunnerActivity::Idle,
                "{name}"
            );
        }
    }

    #[test]
    fn takes_a_runner_started_again_for_done_with_the_job_it_was_killed_at() {
        let log = [
            &STARTING[..],
            &["2026-11-10 07:09:02Z: Running job: build"],
            &STARTING[..],
        ]
        .concat();

        assert_eq!(read(&written(&log)), RunnerActivity::Idle);
    }

    #[test]
    fn says_when_the_lines_say_nothing_of_a_job() {
        let cases: [(&str, &[&str]); 4] = [
            ("the log is empty", &[]),
            ("the runner is still registering", &REGISTERING),
            (
                "the runner could not register",
                &[
                    "Http response code: NotFound from 'POST https://api.github.com/actions/runner-registration'",
                    "The runner could not register, and is stopped rather than restarted.",
                ],
            ),
            (
                "what it said of a job is further back than the lines read",
                &[
                    "2026-11-10 07:10:11Z: Runner connect error: Connection refused. Retrying until reconnected.",
                    "2026-11-10 07:10:40Z: Runner reconnected.",
                ],
            ),
        ];

        for (when, lines) in cases {
            assert_eq!(read(&written(lines)), RunnerActivity::FurtherBack, "{when}");
        }
    }

    #[test]
    fn takes_a_runner_whose_worker_is_writing_for_at_a_job_named_or_not() {
        let whole = [&STARTING[..], &TRACED_JOB[..], &TRACED_WAITING[..]].concat();
        let up_to = |last: &str| {
            let end = whole
                .iter()
                .position(|line| line.starts_with(last))
                .unwrap();
            written(&whole[..=end])
        };
        let from_to = |first: &str, last: &str| {
            let start = whole
                .iter()
                .position(|line| line.starts_with(first))
                .unwrap();
            let end = whole
                .iter()
                .position(|line| line.starts_with(last))
                .unwrap();
            written(&whole[start..=end])
        };

        // The worker has started on a job the runner has yet to name.
        assert_eq!(
            read(&up_to("[WORKER 2026-11-10 07:09:02Z INFO Worker]")),
            RunnerActivity::Running(None)
        );
        // The job is named, and the worker is at it.
        assert_eq!(
            read(&up_to("[RUNNER 2026-11-10 07:10:02Z")),
            running("build")
        );
        // The same moment, with the line that named the job out of sight.
        assert_eq!(
            read(&from_to(
                "[WORKER 2026-11-10 07:09:03Z",
                "[RUNNER 2026-11-10 07:10:02Z"
            )),
            RunnerActivity::Running(None)
        );
        // The job is done, and the runner waits, saying this and that.
        assert_eq!(read(&written(&whole)), RunnerActivity::Idle);
        // The same, with nothing in sight but what it says while it waits.
        assert_eq!(read(&written(&TRACED_WAITING)), RunnerActivity::FurtherBack);
    }

    #[test]
    fn takes_a_worker_writing_after_the_runner_was_told_to_stop_for_still_at_its_job() {
        let stopping = [
            "2026-11-10 07:09:02Z: Running job: build",
            "[WORKER 2026-11-10 07:09:12Z INFO HostContext] Well known directory 'Work': '/home/runner/_work'",
            "Exiting runner...",
            "[RUNNER 2026-11-10 07:10:20Z INFO Terminal] WRITE LINE: Exiting...",
            "Exiting...",
            "[WORKER 2026-11-10 07:10:21Z INFO JobRunner] Cancellation requested.",
        ];
        let stopped = [
            &stopping[..],
            &[
                "2026-11-10 07:10:26Z: Job build completed with result: Canceled",
                "Runner listener exit with 0 return code, stop the service, no retry needed.",
            ],
        ]
        .concat();

        assert_eq!(read(&written(&stopping)), RunnerActivity::Running(None));
        assert_eq!(read(&written(&stopped)), RunnerActivity::Idle);
    }

    #[test]
    fn reads_a_line_alike_whichever_output_it_was_written_to() {
        let log = [
            LogLine::new(LogStream::Out, "2026-11-10 07:07:20Z: Listening for Jobs"),
            LogLine::new(LogStream::Err, "2026-11-10 07:09:02Z: Running job: build"),
            LogLine::new(
                LogStream::Err,
                "2026-11-10 07:10:11Z: Runner connect error: Connection refused. Retrying until reconnected.",
            ),
        ];

        assert_eq!(read(&log), running("build"));
        assert_eq!(read(&log[..1]), RunnerActivity::Idle);
    }

    #[test]
    fn reads_a_line_with_or_without_the_time_before_it() {
        assert_eq!(
            read(&written(&["Listening for Jobs"])),
            RunnerActivity::Idle
        );
        assert_eq!(read(&written(&["Running job: build"])), running("build"));
        assert_eq!(
            read(&written(&["2026-11-10 07:09:02Z: Running job: build\r"])),
            running("build")
        );
    }

    #[test]
    fn passes_over_a_line_that_only_holds_the_runners_words() {
        for line in [
            "echo Running job: build",
            "  Running job: build",
            "2026-11-10 07:09:02: Running job: build",
            "Running job:",
            "2026-11-10 07:09:02Z: Running job:  ",
            "Jobs completed with result: Succeeded",
            "Job completed",
            "Not Listening for Jobs",
            "Exiting",
            "[RUNNER 2026-11-10 07:09:02Z INFO Terminal] WRITE LINE: 2026-11-10 07:09:02Z: Running job: build",
            "[RUNNER 2026-11-10 07:10:02Z INFO Worker] not the worker's, whatever it says",
            "[WORKER] not a line of the diagnostic log",
            "[WORKER 2026-11-10 INFO JobRunner] nor this, without the time",
            "[WORKER 2026-11-10 07:09:03Z",
            "echo [WORKER 2026-11-10 07:09:03Z INFO JobRunner] Job ID 4f0c",
        ] {
            assert_eq!(
                read(&written(&[line])),
                RunnerActivity::FurtherBack,
                "{line:?}"
            );
        }
    }

    #[test]
    fn cuts_a_name_longer_than_a_job_is_shown_under() {
        let long = "x".repeat(JobName::MAX_LENGTH + 40);
        let line = format!("2026-11-10 07:09:02Z: Running job: {long}");

        let RunnerActivity::Running(Some(job)) = read(&written(&[&line])) else {
            panic!("the runner is running a job it named");
        };

        assert_eq!(job.as_str().chars().count(), JobName::MAX_LENGTH);
        assert_eq!(
            job.as_str(),
            format!("{}…", "x".repeat(JobName::MAX_LENGTH - 1))
        );
    }

    #[test]
    fn keeps_a_name_on_one_line_whatever_was_written_in_it() {
        let line = "2026-11-10 07:09:02Z: Running job: build\tand\u{1b}test";

        assert_eq!(read(&written(&[line])), running("build and test"));
    }
}
