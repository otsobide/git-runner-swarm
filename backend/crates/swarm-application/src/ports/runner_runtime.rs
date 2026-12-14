use async_trait::async_trait;
use futures_util::stream::BoxStream;
use swarm_domain::{ImageReference, LogLine, LogTail, LogTime, Runner, RunnerDefinition, RunnerId};
use thiserror::Error;

use crate::ports::LaunchSpec;

/// Where runners run: a container engine, seen as the runners it holds.
///
/// The runtime is also where runners are kept. A runner's definition is
/// stored with its container, so the runners there are, the panel manages,
/// and no runner can be listed whose container is gone, nor a container
/// left unlisted.
#[async_trait]
pub trait RunnerRuntime: Send + Sync {
    /// Checks the engine answers, without asking anything of it.
    async fn ping(&self) -> Result<(), RuntimeError>;

    /// Makes sure containers can be started from `image`, pulling it if
    /// the engine does not have it.
    async fn ensure_image(&self, image: &ImageReference) -> Result<(), RuntimeError>;

    /// Creates the container `runner` runs in, as `spec` says, starts it,
    /// and answers the runner as it is once started.
    async fn launch(
        &self,
        runner: &RunnerDefinition,
        spec: &LaunchSpec,
    ) -> Result<Runner, RuntimeError>;

    /// Every runner the panel manages, in no particular order.
    async fn list(&self) -> Result<Vec<Runner>, RuntimeError>;

    /// The runner with this id, if the panel manages one.
    async fn find(&self, id: RunnerId) -> Result<Option<Runner>, RuntimeError>;

    /// Starts a runner's container. Starting one already running does
    /// nothing.
    async fn start(&self, id: RunnerId) -> Result<(), RuntimeError>;

    /// Stops a runner's container, giving the runner time to stop cleanly.
    /// Stopping one already stopped does nothing.
    async fn stop(&self, id: RunnerId) -> Result<(), RuntimeError>;

    /// Removes a runner's container, stopping it first if it runs.
    async fn remove(&self, id: RunnerId) -> Result<(), RuntimeError>;

    /// The latest lines a runner's container logged, as many as `tail`
    /// says at most, oldest first.
    async fn logs(&self, id: RunnerId, tail: LogTail) -> Result<Vec<LogLine>, RuntimeError>;

    /// Whether the engine has `image`, so that containers can be started
    /// from it without pulling anything.
    async fn has_image(&self, image: &ImageReference) -> Result<bool, RuntimeError>;

    /// Pulls `image` whether or not the engine has it, which is how an
    /// image whose tag has moved is brought up to date, and tells
    /// `progress` how far along the pull is each time that changes.
    ///
    /// The figure never goes backwards, and is
    /// [`PullProgress::UNKNOWN`] for as long as the engine cannot say.
    async fn pull_image(
        &self,
        image: &ImageReference,
        progress: &(dyn Fn(PullProgress) + Send + Sync),
    ) -> Result<(), RuntimeError>;

    /// A runner's log, read as `read` says, as a stream of its lines,
    /// oldest first: each with the time it was logged, if the runtime
    /// records one, and a line the runtime keeps in parts put back
    /// together. Following, the stream goes on with each line as it is
    /// logged, and ends when the runner stops, at once if it is not
    /// running; otherwise it ends with the latest line. Dropping it stops
    /// the reading.
    async fn stream_logs(&self, id: RunnerId, read: LogRead) -> Result<LogLines, RuntimeError>;
}

/// Which of a runner's log lines to read, and whether to go on with each
/// line logged after them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogRead {
    /// Only the latest lines, as many as it says, before any are left out
    /// for `since`; every line the runtime keeps when `None`.
    pub tail: Option<LogTail>,
    /// Leaves out the lines logged before this time.
    pub since: Option<LogTime>,
    /// Goes on with each line as it is logged, until the runner stops.
    pub follow: bool,
}

/// A runner's log lines as they are read, oldest first: a stream, so a
/// long log is never held whole, and a line can come as it is logged.
pub type LogLines = BoxStream<'static, Result<LogLine, RuntimeError>>;

/// Why a runtime could not do what it was asked.
#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("there is no runner {0}")]
    NotFound(RunnerId),

    #[error("the image {image} could not be pulled: {reason}")]
    ImageUnavailable {
        image: ImageReference,
        reason: String,
    },

    #[error("the container engine cannot be reached: {0}")]
    Unreachable(String),

    #[error("the container engine failed: {0}")]
    Failed(String),
}

/// How far along the pull of an image is: so many hundredths of the way,
/// or not known, as before the engine has said what there is to pull.
///
/// Not knowing comes before every figure, so the further of two is the
/// greater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct PullProgress(Option<u8>);

impl PullProgress {
    /// How far along a pull is before anything is known of it.
    pub const UNKNOWN: Self = Self(None);

    /// `percent` hundredths of the way. A pull is never further along
    /// than done: more than 100 is 100.
    pub fn percent(percent: u8) -> Self {
        Self(Some(percent.min(100)))
    }

    /// The hundredths of the way, 0 to 100; `None` while they are not
    /// known.
    pub fn as_percent(self) -> Option<u8> {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_never_further_along_than_done() {
        assert_eq!(PullProgress::percent(42).as_percent(), Some(42));
        assert_eq!(PullProgress::percent(250).as_percent(), Some(100));
    }

    #[test]
    fn knows_nothing_of_a_pull_until_told() {
        assert_eq!(PullProgress::default(), PullProgress::UNKNOWN);
        assert_eq!(PullProgress::UNKNOWN.as_percent(), None);
    }

    #[test]
    fn takes_the_further_of_two_for_the_greater() {
        assert!(PullProgress::UNKNOWN < PullProgress::percent(0));
        assert!(PullProgress::percent(0) < PullProgress::percent(1));
        assert_eq!(
            PullProgress::percent(40).max(PullProgress::UNKNOWN),
            PullProgress::percent(40)
        );
    }
}
