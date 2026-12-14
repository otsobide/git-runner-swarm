//! The application: what the panel does with runners (create them, list
//! them, start, stop and delete them), written against ports, the traits
//! in [`ports`], which adapters implement.
//!
//! Nothing here knows which container engine runs a runner, or which image
//! it runs: an adapter of [`ports::RunnerImage`] knows how to start one
//! image, and an adapter of the runtime port knows one engine.

mod following;
mod forge_view;
mod images;
pub mod ports;
mod pulls;
mod service;
#[cfg(test)]
mod testing;

pub use following::{FollowedLine, FollowedLines};
pub use forge_view::{ForgeStatus, ForgeView};
pub use images::RunnerImages;
pub use pulls::{ImagePull, ImagePullJob, ImageState};
pub use service::{CreateRunner, RunnerError, RunnerService};
