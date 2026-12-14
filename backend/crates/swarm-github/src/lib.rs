//! The adapters for GitHub: how to start a container of an image so the
//! GitHub Actions runner in it registers and takes jobs, and an account
//! on GitHub, for what the panel asks GitHub itself.

mod account;
mod activity;
mod api_address;
mod official;

pub use account::GitHubTokenAccount;
pub use api_address::ApiAddress;
pub use official::GitHubOfficialImage;
