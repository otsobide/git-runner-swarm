//! How far along a pull is, worked out from what the engine says of the
//! image's layers, one event at a time.

use std::collections::HashMap;

use bollard::models::CreateImageInfo;
use swarm_application::ports::PullProgress;

/// All of a layer's download, or all of its extraction, in the
/// thousandths either is counted in.
const WHOLE: u64 = 1000;

/// The layers of an image being pulled, as the engine has reported them
/// so far, and how far along they make the pull.
///
/// An engine says nothing of a pull as a whole, only what becomes of
/// each layer: waiting, so much downloaded, downloaded, so much
/// extracted, pulled. The one figure made of that is the share of the
/// layers' work that is done, where:
///
/// - **every layer counts the same**, whatever its size. An engine says
///   how large a layer is only once it downloads it, and not even then
///   for one fetched between two reports; a figure in bytes would be
///   unknown for most of a pull, and fall back each time a size came to
///   be known. Counted in layers, it does not advance evenly: a large
///   layer holds it longer than a small one;
/// - **half of a layer is its download, half its extraction**, and
///   neither half is whole until the engine says it is done. An engine
///   that does not measure an extraction (Docker's containerd image
///   store only times it) has that half counted when the layer is
///   pulled;
/// - **a layer the engine already has is done**, so an image pulled
///   again for a few new layers starts most of the way;
/// - **what is not a layer is not counted**: the containerd image store
///   reports the image's configuration and manifests as downloads too,
///   and they are never extracted;
/// - **it is not known until the engine works on a layer**. A pull
///   begins with the engine naming the layers one after another, those
///   it has first: a figure made of the first few named would say the
///   pull was done before it had begun. Nor is it ever known for an
///   image that turns out to be up to date, of which no layer is named;
/// - **it never goes backwards**: a download begun again, or a layer
///   named late, leaves the figure where it was until the pull is past
///   it.
#[derive(Debug, Default)]
pub(crate) struct LayerProgress {
    layers: HashMap<String, Layer>,
    /// Whether the engine has worked on a layer yet, and so has named
    /// the layers there are.
    begun: bool,
    furthest: PullProgress,
}

/// How much of a layer is there, in thousandths of its download and of
/// its extraction.
#[derive(Debug, Default, Clone, Copy)]
struct Layer {
    downloaded: u64,
    extracted: u64,
}

impl Layer {
    /// A layer there is nothing left to do for.
    const PULLED: Self = Self {
        downloaded: WHOLE,
        extracted: WHOLE,
    };
}

impl LayerProgress {
    /// Takes in what the engine says next of the pull, and answers how
    /// far along the pull is if that is further than it was.
    pub(crate) fn advance(&mut self, event: &CreateImageInfo) -> Option<PullProgress> {
        let (Some(id), Some(status)) = (event.id.as_deref(), event.status.as_deref()) else {
            return None;
        };
        // A measure never makes a half whole: the engine says when it is.
        let measured = event
            .progress_detail
            .as_ref()
            .and_then(|detail| thousandths(detail.current, detail.total))
            .unwrap_or(0)
            .min(WHOLE - 1);
        let worked_on = match status {
            "Pulling fs layer" | "Waiting" => {
                self.layers.entry(id.to_owned()).or_default();
                false
            }
            "Already exists" => {
                self.layers.insert(id.to_owned(), Layer::PULLED);
                false
            }
            // Of a layer alone: what else is downloaded was never named
            // as one.
            "Downloading" => {
                let layer = self.layers.get_mut(id)?;
                layer.downloaded = layer.downloaded.max(measured);
                true
            }
            "Verifying Checksum" | "Download complete" => {
                self.layers.get_mut(id)?.downloaded = WHOLE;
                true
            }
            "Extracting" => {
                let layer = self.layers.entry(id.to_owned()).or_default();
                layer.downloaded = WHOLE;
                layer.extracted = layer.extracted.max(measured);
                true
            }
            "Pull complete" => {
                self.layers.insert(id.to_owned(), Layer::PULLED);
                true
            }
            _ => return None,
        };
        self.begun |= worked_on;
        if !self.begun {
            return None;
        }

        let now = self.done();
        (now > self.furthest).then(|| {
            self.furthest = now;
            now
        })
    }

    /// The share of the layers' work that is done, in hundredths, rounded
    /// down: all of it only once every layer is pulled.
    fn done(&self) -> PullProgress {
        let layers = u64::try_from(self.layers.len()).unwrap_or(u64::MAX);
        if layers == 0 {
            return PullProgress::UNKNOWN;
        }
        let done: u64 = self
            .layers
            .values()
            .map(|layer| layer.downloaded + layer.extracted)
            .sum();
        let percent = done.saturating_mul(100) / layers.saturating_mul(2 * WHOLE);
        PullProgress::percent(u8::try_from(percent).unwrap_or(100))
    }
}

/// How much `current` is of `total`, in thousandths, when the engine
/// measures both in the same unit: it gives a total only then. Without a
/// total there is no saying, as of an extraction timed in seconds.
fn thousandths(current: Option<i64>, total: Option<i64>) -> Option<u64> {
    let total = u64::try_from(total?).ok().filter(|total| *total > 0)?;
    let current = u64::try_from(current?).ok()?;
    Some((current.min(total).saturating_mul(WHOLE) / total).min(WHOLE))
}

#[cfg(test)]
mod tests {
    use bollard::models::ProgressDetail;

    use super::*;

    /// What an engine says of a layer, with no measure of it.
    fn said(id: &str, status: &str) -> CreateImageInfo {
        CreateImageInfo {
            id: Some(id.to_owned()),
            status: Some(status.to_owned()),
            progress_detail: Some(ProgressDetail::default()),
            ..CreateImageInfo::default()
        }
    }

    /// What an engine says of a layer, `current` of `total` through it.
    fn measured(id: &str, status: &str, current: i64, total: i64) -> CreateImageInfo {
        CreateImageInfo {
            progress_detail: Some(ProgressDetail {
                current: Some(current),
                total: Some(total),
            }),
            ..said(id, status)
        }
    }

    /// What an engine says of the pull itself, of no layer.
    fn status(status: &str) -> CreateImageInfo {
        CreateImageInfo {
            status: Some(status.to_owned()),
            ..CreateImageInfo::default()
        }
    }

    /// Every figure a pull gives out as it is told `events`, in order.
    fn figures(events: &[CreateImageInfo]) -> Vec<Option<u8>> {
        let mut progress = LayerProgress::default();
        events
            .iter()
            .filter_map(|event| progress.advance(event))
            .map(PullProgress::as_percent)
            .collect()
    }

    /// How far along a pull is once it was told `events`.
    fn after(events: &[CreateImageInfo]) -> Option<u8> {
        figures(events).last().copied().flatten()
    }

    #[test]
    fn knows_nothing_until_the_engine_works_on_a_layer() {
        assert_eq!(
            figures(&[
                said("1.36", "Pulling from library/busybox"),
                said("there", "Already exists"),
                said("a", "Pulling fs layer"),
                said("b", "Pulling fs layer"),
                said("b", "Waiting"),
            ]),
            []
        );
    }

    #[test]
    fn knows_nothing_of_the_pull_of_an_image_that_is_up_to_date() {
        assert_eq!(
            figures(&[
                said("1.36", "Pulling from library/busybox"),
                status("Digest: sha256:73aaf090f3d8"),
                status("Status: Image is up to date for busybox:1.36"),
            ]),
            []
        );
    }

    #[test]
    fn counts_half_of_a_layer_for_its_download_and_half_for_its_extraction() {
        assert_eq!(
            figures(&[
                said("a", "Pulling fs layer"),
                measured("a", "Downloading", 50, 100),
                said("a", "Download complete"),
                measured("a", "Extracting", 50, 100),
                said("a", "Pull complete"),
            ]),
            [Some(25), Some(50), Some(75), Some(100)]
        );
    }

    #[test]
    fn counts_every_layer_the_same_whatever_its_size() {
        assert_eq!(
            after(&[
                said("small", "Pulling fs layer"),
                said("large", "Pulling fs layer"),
                measured("small", "Downloading", 10, 10),
                said("small", "Pull complete"),
                measured("large", "Downloading", 500_000_000, 2_000_000_000),
            ]),
            Some(56)
        );
    }

    #[test]
    fn counts_a_layer_whose_size_is_not_known_as_not_begun() {
        assert_eq!(
            figures(&[
                said("a", "Pulling fs layer"),
                said("b", "Pulling fs layer"),
                said("b", "Waiting"),
                said("a", "Pull complete"),
                said("b", "Downloading"),
            ]),
            [Some(50)]
        );
    }

    #[test]
    fn counts_a_layer_the_engine_already_has_as_done() {
        assert_eq!(
            figures(&[
                said("there", "Already exists"),
                said("there-too", "Already exists"),
                said("and-there", "Already exists"),
                said("new", "Pulling fs layer"),
                said("new", "Download complete"),
                said("new", "Pull complete"),
            ]),
            [Some(87), Some(100)]
        );
    }

    #[test]
    fn counts_a_layer_found_to_be_there_once_the_pull_has_begun() {
        assert_eq!(
            figures(&[
                said("a", "Pulling fs layer"),
                said("b", "Pulling fs layer"),
                said("a", "Download complete"),
                said("b", "Already exists"),
            ]),
            [Some(25), Some(75)]
        );
    }

    #[test]
    fn never_goes_backwards_when_a_download_begins_again() {
        assert_eq!(
            figures(&[
                said("a", "Pulling fs layer"),
                measured("a", "Downloading", 80, 100),
                said("a", "Retrying in 5 seconds"),
                measured("a", "Downloading", 10, 100),
                measured("a", "Downloading", 90, 100),
            ]),
            [Some(40), Some(45)]
        );
    }

    #[test]
    fn never_goes_backwards_when_a_layer_is_named_late() {
        assert_eq!(
            figures(&[
                said("a", "Pulling fs layer"),
                said("a", "Download complete"),
                said("b", "Pulling fs layer"),
                said("b", "Download complete"),
                said("a", "Pull complete"),
                said("b", "Pull complete"),
            ]),
            [Some(50), Some(75), Some(100)]
        );
    }

    #[test]
    fn leaves_out_what_is_downloaded_without_being_a_layer() {
        assert_eq!(
            figures(&[
                said("layer", "Pulling fs layer"),
                measured("configuration", "Downloading", 2026, 2026),
                said("configuration", "Download complete"),
                said("layer", "Pull complete"),
            ]),
            [Some(100)]
        );
    }

    #[test]
    fn takes_an_extraction_that_is_only_timed_for_half_until_it_is_done() {
        let seconds = |elapsed| CreateImageInfo {
            progress_detail: Some(ProgressDetail {
                current: Some(elapsed),
                total: None,
            }),
            ..said("a", "Extracting")
        };

        assert_eq!(
            figures(&[
                said("a", "Pulling fs layer"),
                said("a", "Download complete"),
                seconds(1),
                seconds(240),
                said("a", "Pull complete"),
            ]),
            [Some(50), Some(100)]
        );
    }

    #[test]
    fn is_done_only_once_the_engine_says_every_layer_is_pulled() {
        assert_eq!(
            figures(&[
                said("a", "Pulling fs layer"),
                measured("a", "Downloading", 100, 100),
                measured("a", "Extracting", 100, 100),
                said("a", "Pull complete"),
            ]),
            [Some(49), Some(99), Some(100)]
        );
    }

    #[test]
    fn makes_nothing_of_a_measure_that_measures_nothing() {
        assert_eq!(thousandths(Some(5), None), None);
        assert_eq!(thousandths(None, Some(10)), None);
        assert_eq!(thousandths(Some(5), Some(0)), None);
        assert_eq!(thousandths(Some(-1), Some(10)), None);
        assert_eq!(thousandths(Some(5), Some(10)), Some(500));
        assert_eq!(thousandths(Some(20), Some(10)), Some(1000));
    }

    /// A pull as Docker's containerd image store reported it, of an image
    /// of one layer: a layer fetched between two reports, so never
    /// measured, extracted for a time, and the image's configuration
    /// downloaded beside it.
    #[test]
    fn follows_a_pull_as_the_containerd_image_store_reports_it() {
        let extracting = CreateImageInfo {
            progress_detail: Some(ProgressDetail {
                current: Some(1),
                total: None,
            }),
            ..said("034d6572bf28", "Extracting")
        };

        assert_eq!(
            figures(&[
                said("1.36", "Pulling from library/busybox"),
                said("034d6572bf28", "Pulling fs layer"),
                said("034d6572bf28", "Download complete"),
                extracting.clone(),
                measured("5108bc06b83a", "Downloading", 2026, 2026),
                extracting,
                said("5108bc06b83a", "Download complete"),
                said("034d6572bf28", "Pull complete"),
                status("Digest: sha256:73aaf090f3d8"),
                status("Status: Downloaded newer image for busybox:1.36"),
            ]),
            [Some(50), Some(100)]
        );
    }

    /// A pull as Docker's own image store reports it, of an image of two
    /// layers, the first of them there already: the other measured in
    /// bytes, downloading and then extracting.
    #[test]
    fn follows_a_pull_as_dockers_own_image_store_reports_it() {
        assert_eq!(
            figures(&[
                said("3.22", "Pulling from library/alpine"),
                said("4abcf2066143", "Already exists"),
                said("9824c27679d3", "Pulling fs layer"),
                said("9824c27679d3", "Waiting"),
                measured("9824c27679d3", "Downloading", 1_000_000, 4_000_000),
                measured("9824c27679d3", "Downloading", 4_000_000, 4_000_000),
                said("9824c27679d3", "Verifying Checksum"),
                said("9824c27679d3", "Download complete"),
                measured("9824c27679d3", "Extracting", 2_000_000, 4_000_000),
                measured("9824c27679d3", "Extracting", 4_000_000, 4_000_000),
                said("9824c27679d3", "Pull complete"),
                status("Digest: sha256:4bcff63911fc"),
                status("Status: Downloaded newer image for alpine:3.22"),
            ]),
            [Some(56), Some(74), Some(75), Some(87), Some(99), Some(100)]
        );
    }
}
