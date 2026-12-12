use std::fmt;
use std::sync::Arc;

use swarm_domain::{Forge, Runner};

use crate::ports::RunnerImage;

/// The runner images runners can be created from, each under its own key.
///
/// The first image given for a forge is that forge's default, the one a
/// runner is created from when no image is asked for.
#[derive(Clone, Default)]
pub struct RunnerImages(Vec<Arc<dyn RunnerImage>>);

impl RunnerImages {
    /// # Panics
    ///
    /// When two images share a key: the panel could not tell them apart.
    pub fn new(images: impl IntoIterator<Item = Arc<dyn RunnerImage>>) -> Self {
        let images: Vec<Arc<dyn RunnerImage>> = images.into_iter().collect();
        for (index, image) in images.iter().enumerate() {
            assert!(
                images[..index]
                    .iter()
                    .all(|earlier| earlier.key() != image.key()),
                "two runner images share the key `{}`",
                image.key()
            );
        }
        Self(images)
    }

    /// The image with this key.
    pub fn find(&self, key: &str) -> Option<&dyn RunnerImage> {
        self.iter().find(|image| image.key() == key)
    }

    /// The image runners of `forge` are created from unless another is
    /// asked for: the first one given for it.
    pub fn default_for(&self, forge: Forge) -> Option<&dyn RunnerImage> {
        self.iter().find(|image| image.forge() == forge)
    }

    /// Every image, in the order given.
    pub fn iter(&self) -> impl Iterator<Item = &dyn RunnerImage> {
        self.0.iter().map(AsRef::as_ref)
    }

    /// The image that knows `runner`: the adapter to ask what the runner
    /// in it is doing.
    ///
    /// A runner's container records the forge the runner registers with
    /// and the image it runs, not the key of the adapter it was created
    /// from. So this is the adapter of the runner's forge whose image is
    /// the one the runner runs. When none is, as for a runner created
    /// before the panel was told another image, or another tag of it, it
    /// is the forge's default: a forge's runners most likely talk alike
    /// whichever image holds them, and an adapter that makes nothing of
    /// what one says answers so. `None` when the panel has no image for
    /// the runner's forge at all.
    pub fn for_runner(&self, runner: &Runner) -> Option<&dyn RunnerImage> {
        let forge = runner.definition().forge();
        self.iter()
            .find(|image| image.forge() == forge && image.image() == runner.image())
            .or_else(|| self.default_for(forge))
    }
}

impl fmt::Debug for RunnerImages {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.iter().map(RunnerImage::key))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use swarm_domain::{
        ImageReference, RunnerDefinition, RunnerId, RunnerLabels, RunnerLifecycle, RunnerName,
        RunnerScope, RunnerStatus,
    };

    use super::*;
    use crate::testing::FakeImage;

    fn images() -> RunnerImages {
        RunnerImages::new([
            Arc::new(FakeImage::new("github-official", Forge::GitHub)) as Arc<dyn RunnerImage>,
            Arc::new(FakeImage::new("github-custom", Forge::GitHub)),
        ])
    }

    #[test]
    fn finds_an_image_by_its_key() {
        let images = images();

        assert_eq!(
            images.find("github-custom").map(RunnerImage::key),
            Some("github-custom")
        );
        assert!(images.find("gitea").is_none());
    }

    #[test]
    fn defaults_to_the_first_image_given_for_a_forge() {
        let images = images();

        assert_eq!(
            images.default_for(Forge::GitHub).map(RunnerImage::key),
            Some("github-official")
        );
    }

    #[test]
    fn has_no_default_for_a_forge_it_has_no_image_for() {
        assert!(RunnerImages::default().default_for(Forge::GitHub).is_none());
    }

    /// A GitHub runner, running `image`.
    fn running(image: &str) -> Runner {
        Runner::new(
            RunnerDefinition::new(
                RunnerId::generate(),
                Forge::GitHub,
                RunnerScope::parse_url("https://github.com/otsobide/mindweaver").unwrap(),
                RunnerName::new("builder").unwrap(),
                RunnerLabels::default(),
                RunnerLifecycle::Persistent,
            ),
            ImageReference::new(image).unwrap(),
            RunnerStatus::Running,
            SystemTime::UNIX_EPOCH,
        )
    }

    #[test]
    fn finds_a_runners_image_by_the_image_the_runner_runs() {
        let images = images();

        assert_eq!(
            images
                .for_runner(&running("github-custom:latest"))
                .map(RunnerImage::key),
            Some("github-custom")
        );
    }

    #[test]
    fn takes_a_runner_of_an_image_it_no_longer_has_for_its_forges_default() {
        let images = images();

        assert_eq!(
            images
                .for_runner(&running("github-official:2.338.2"))
                .map(RunnerImage::key),
            Some("github-official")
        );
    }

    #[test]
    fn has_no_image_for_a_runner_of_a_forge_it_has_no_image_for() {
        let images = RunnerImages::default();

        assert!(
            images
                .for_runner(&running("github-official:latest"))
                .is_none()
        );
    }

    #[test]
    #[should_panic(expected = "two runner images share the key `github-official`")]
    fn refuses_two_images_under_one_key() {
        let _ = RunnerImages::new([
            Arc::new(FakeImage::new("github-official", Forge::GitHub)) as Arc<dyn RunnerImage>,
            Arc::new(FakeImage::new("github-official", Forge::GitHub)),
        ]);
    }
}
