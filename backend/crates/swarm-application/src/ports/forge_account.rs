use async_trait::async_trait;
use swarm_domain::{Forge, ForgeAddress, RegistrationToken, RunnerName, RunnerScope};
use thiserror::Error;

/// A forge, through an account the panel has on it: what the panel can
/// ask the forge itself, rather than a person, about its runners.
///
/// The panel needs no account: without one, a person brings each runner's
/// registration token, and the forge is told nothing when a runner goes.
/// With one, the panel asks for the tokens, has the forge forget the
/// runners it deletes, and shows what the forge says of each.
///
/// One adapter per way of holding an account on a forge: a personal
/// access token for GitHub, and a GitHub App, or another forge's token,
/// would each be another. The adapter keeps the credential, and is the
/// one place that sends it anywhere.
#[async_trait]
pub trait ForgeAccount: Send + Sync {
    /// The kind of forge the account is on.
    fn forge(&self) -> Forge;

    /// Where that forge is, as the URLs of the runners it serves have it:
    /// `https://github.com`. The account is asked about runners there and
    /// no others: a runner of the same forge served elsewhere is none of
    /// its business, and is never named to it.
    fn address(&self) -> &ForgeAddress;

    /// A token to register one runner in `scope` with, which the forge
    /// issues for a short while.
    async fn registration_token(
        &self,
        scope: &RunnerScope,
    ) -> Result<RegistrationToken, ForgeError>;

    /// Every runner the forge lists for `scope`, whoever registered it.
    async fn runners(&self, scope: &RunnerScope) -> Result<Vec<ForgeRunner>, ForgeError>;

    /// Has the forge forget the runner it lists as `name` in `scope`. One
    /// it does not list is forgotten already, which is no error.
    async fn remove_runner(&self, scope: &RunnerScope, name: &RunnerName)
    -> Result<(), ForgeError>;
}

/// A runner as its forge lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeRunner {
    /// What the forge lists it as. Not a `RunnerName`: a scope's runners
    /// are not all the panel's, and the forge names the others as it
    /// likes.
    pub name: String,
    /// Whether it is connected to the forge, waiting for jobs or running
    /// one.
    pub online: bool,
    /// Whether it is running a job.
    pub busy: bool,
}

/// Why a forge did not do what the panel's account asked of it.
#[derive(Debug, Error)]
pub enum ForgeError {
    /// The forge does not know the account's credential, or does not let
    /// it do what was asked. `needs` says what a credential must be
    /// allowed for the forge to let it.
    #[error("the panel's token was refused: {reason}; {needs}")]
    Refused { reason: String, needs: String },

    /// The forge knows no such owner or repository, as far as the
    /// account can see: forges answer the same for what is not there and
    /// for what a credential may not see.
    #[error("{scope} was not found with the panel's token: {reason}")]
    ScopeNotFound { scope: RunnerScope, reason: String },

    #[error("the forge cannot be reached: {0}")]
    Unreachable(String),

    #[error("the forge failed: {0}")]
    Failed(String),
}
