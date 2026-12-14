//! The pulls of the images runners are created from: which are under
//! way and how far along, and why the last pull of an image failed.
//!
//! They are kept in memory, and nowhere else. An engine keeps images,
//! and nothing of how one came to be there or failed to; and a pull is
//! worth knowing of only while the panel that was asked for it runs. A
//! panel started again has forgotten its pulls, and finds the images
//! they left.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker, ready};

use swarm_domain::{Forge, ImageReference};

use crate::ports::{PullProgress, RunnerImage, RunnerRuntime, RuntimeError};

/// An image runners can be created from, and what there is of it where
/// runners run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageState {
    /// What the image is chosen by: see [`RunnerImage::key`].
    pub key: String,
    pub forge: Forge,
    pub image: ImageReference,
    pub description: String,
    /// Whether the runtime has the image, so that a runner is created
    /// from it without anything being pulled first.
    pub present: bool,
    /// The pull the panel was last asked for of the image, while it is
    /// under way or once it has failed. `None` when it ended well, or
    /// when none was asked for since the panel started.
    pub pull: Option<ImagePull>,
}

impl ImageState {
    pub(crate) fn new(image: &dyn RunnerImage, present: bool, pull: Option<ImagePull>) -> Self {
        Self {
            key: image.key().to_owned(),
            forge: image.forge(),
            image: image.image().clone(),
            description: image.description().to_owned(),
            present,
            pull,
        }
    }
}

/// How the pull of an image is doing, or why it came to nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImagePull {
    /// Under way, and this far along.
    Pulling(PullProgress),
    /// Ended without the image pulled, for the reason given, in words
    /// for whoever asked.
    Failed(String),
}

/// The pulls the panel was asked for, by the image each one pulls.
///
/// One image is pulled once at a time: a pull asked for while another
/// of the same image is under way is that other.
#[derive(Default)]
pub(crate) struct Pulls(Mutex<Account>);

#[derive(Default)]
struct Account {
    pulls: HashMap<ImageReference, ImagePull>,
    /// Whoever waits for a pull to end, to be woken when any does.
    waiting: Vec<Waker>,
}

impl Pulls {
    /// How the pull last asked for of `image` is doing: under way, or
    /// failed. `None` when it ended well, or none was asked for.
    pub(crate) fn of(&self, image: &ImageReference) -> Option<ImagePull> {
        self.account().pulls.get(image).cloned()
    }

    /// Has `image` pulled by `runtime`, unless it is being pulled
    /// already. Answers how the pull of the image is doing, and the pull
    /// to run if one began: a pull under way is joined, not doubled.
    pub(crate) fn pull(
        self: &Arc<Self>,
        runtime: &Arc<dyn RunnerRuntime>,
        image: &ImageReference,
    ) -> (ImagePull, Option<ImagePullJob>) {
        let pulling = ImagePull::Pulling(PullProgress::UNKNOWN);
        match self.account().pulls.entry(image.clone()) {
            Entry::Occupied(under_way) if matches!(under_way.get(), ImagePull::Pulling(_)) => {
                return (under_way.get().clone(), None);
            }
            // Why the last one failed gives way to the one that begins.
            Entry::Occupied(mut failed) => {
                failed.insert(pulling.clone());
            }
            Entry::Vacant(none) => {
                none.insert(pulling.clone());
            }
        }
        let job = ImagePullJob::new(runtime.clone(), self.clone(), image.clone());
        (pulling, Some(job))
    }

    /// Waits for the pull of `image` under way to end, however it ends.
    /// With none under way, there is nothing to wait for.
    pub(crate) async fn ended(&self, image: &ImageReference) {
        poll_fn(|context| {
            let mut account = self.account();
            if !matches!(account.pulls.get(image), Some(ImagePull::Pulling(_))) {
                return Poll::Ready(());
            }
            let waker = context.waker();
            if !account
                .waiting
                .iter()
                .any(|waiting| waiting.will_wake(waker))
            {
                account.waiting.push(waker.clone());
            }
            Poll::Pending
        })
        .await;
    }

    /// Notes how far along the pull of `image` is. A pull is never taken
    /// for less far along than it was, whatever a runtime says.
    fn advance(&self, image: &ImageReference, progress: PullProgress) {
        if let Some(ImagePull::Pulling(so_far)) = self.account().pulls.get_mut(image) {
            *so_far = (*so_far).max(progress);
        }
    }

    /// Notes that the pull of `image` ended, with why if it failed, and
    /// lets whoever waited for it go on.
    fn end(&self, image: &ImageReference, failure: Option<String>) {
        let waiting = {
            let mut account = self.account();
            match failure {
                Some(reason) => account
                    .pulls
                    .insert(image.clone(), ImagePull::Failed(reason)),
                None => account.pulls.remove(image),
            };
            std::mem::take(&mut account.waiting)
        };
        for waker in waiting {
            waker.wake();
        }
    }

    /// The account of the pulls. Nothing done while it is held can stop
    /// half-way, so one left by a thread that panicked is as good as any.
    fn account(&self) -> MutexGuard<'_, Account> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A pull that was asked for, to be carried through: a future that pulls
/// the image, keeping the panel's account of the pull as it goes, and
/// ends as the pull did.
///
/// The application starts no task of its own, so whoever asks for a pull
/// is handed it to run, somewhere it is not dropped with the request
/// that asked: a pull takes minutes, and must not end because a browser
/// was closed or a proxy stopped waiting. Dropped before it ends, or
/// never run, it is kept as a pull that failed, having been interrupted.
#[must_use = "an image is pulled only while its pull is polled"]
pub struct ImagePullJob {
    pull: Pin<Box<dyn Future<Output = Result<(), RuntimeError>> + Send>>,
    pulls: Arc<Pulls>,
    image: ImageReference,
    ended: bool,
}

impl ImagePullJob {
    fn new(runtime: Arc<dyn RunnerRuntime>, pulls: Arc<Pulls>, image: ImageReference) -> Self {
        let pull = {
            let (pulls, image) = (pulls.clone(), image.clone());
            Box::pin(async move {
                runtime
                    .pull_image(&image, &|progress| pulls.advance(&image, progress))
                    .await
            })
        };
        Self {
            pull,
            pulls,
            image,
            ended: false,
        }
    }

    /// The image it pulls.
    pub fn image(&self) -> &ImageReference {
        &self.image
    }
}

impl Future for ImagePullJob {
    type Output = Result<(), RuntimeError>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let pulled = ready!(self.pull.as_mut().poll(context));
        self.ended = true;
        self.pulls
            .end(&self.image, pulled.as_ref().err().map(ToString::to_string));
        Poll::Ready(pulled)
    }
}

impl Drop for ImagePullJob {
    fn drop(&mut self) {
        if !self.ended {
            let interrupted = RuntimeError::ImageUnavailable {
                image: self.image.clone(),
                reason: "the pull was interrupted before it ended".to_owned(),
            };
            self.pulls.end(&self.image, Some(interrupted.to_string()));
        }
    }
}

impl fmt::Debug for ImagePullJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImagePullJob")
            .field("image", &self.image)
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeRuntime;

    fn image() -> ImageReference {
        ImageReference::new("github-official:latest").unwrap()
    }

    /// Pulls with one of `image` under way, on a runtime that holds it.
    fn pulling() -> (Arc<Pulls>, ImagePullJob) {
        let pulls = Arc::new(Pulls::default());
        let runtime: Arc<dyn RunnerRuntime> = Arc::new(FakeRuntime::holding_pulls());
        let (_, job) = pulls.pull(&runtime, &image());
        (pulls, job.expect("a pull to run"))
    }

    #[test]
    fn knows_of_no_pull_until_one_is_asked_for() {
        assert_eq!(Pulls::default().of(&image()), None);
    }

    #[test]
    fn never_takes_a_pull_for_less_far_along_than_it_was() {
        let (pulls, _job) = pulling();

        pulls.advance(&image(), PullProgress::percent(40));
        pulls.advance(&image(), PullProgress::percent(15));
        pulls.advance(&image(), PullProgress::UNKNOWN);

        assert_eq!(
            pulls.of(&image()),
            Some(ImagePull::Pulling(PullProgress::percent(40)))
        );
    }

    #[test]
    fn notes_nothing_of_a_pull_that_is_not_under_way() {
        let (pulls, job) = pulling();
        drop(job);
        let failed = pulls.of(&image());

        pulls.advance(&image(), PullProgress::percent(40));

        assert!(matches!(failed, Some(ImagePull::Failed(_))));
        assert_eq!(pulls.of(&image()), failed);
    }

    #[tokio::test]
    async fn has_nothing_to_wait_for_without_a_pull_under_way() {
        let (pulls, job) = pulling();
        let other = ImageReference::new("github-custom:latest").unwrap();

        pulls.ended(&other).await;
        drop(job);
        pulls.ended(&image()).await;
    }
}
