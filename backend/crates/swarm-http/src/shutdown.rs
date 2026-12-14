//! The server being asked to stop, which ends the answers it would go on
//! sending for ever.

use std::fmt;

use futures_util::future::{self, BoxFuture, FutureExt, Shared};

/// The server being asked to stop.
///
/// An answer that goes on for as long as its client reads it, a runner's
/// log followed, would keep a server that finishes what it serves before
/// it exits from ever exiting. Such answers end when the shutdown is
/// asked for, without the event that says the runner stopped, so the
/// client takes it for a dropped connection, and follows again once the
/// server is back.
///
/// The router is given it as an extension:
/// `router.layer(Extension(Shutdown::on(signal)))`. Without one, such
/// answers end only when their client goes.
#[derive(Clone)]
pub struct Shutdown(Shared<BoxFuture<'static, ()>>);

impl Shutdown {
    /// A shutdown asked for when `signal` resolves.
    pub fn on(signal: impl Future<Output = ()> + Send + 'static) -> Self {
        Self(signal.boxed().shared())
    }

    /// A shutdown never asked for.
    pub fn never() -> Self {
        Self::on(future::pending())
    }

    /// Resolves once the shutdown is asked for, as often as it is awaited:
    /// what the server stops serving on, and each endless answer ends on.
    pub fn requested(&self) -> impl Future<Output = ()> + Send + 'static {
        self.0.clone()
    }
}

impl fmt::Debug for Shutdown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shutdown")
            .field("requested", &self.0.peek().is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;

    use super::*;

    #[test]
    fn resolves_for_everyone_waiting_once_it_is_asked_for() {
        let (asked, ask) = futures_util::future::abortable(future::pending::<()>());
        let shutdown = Shutdown::on(asked.map(drop));
        let first = shutdown.requested();
        let second = shutdown.clone().requested();

        assert!(shutdown.requested().now_or_never().is_none());
        ask.abort();

        assert!(first.now_or_never().is_some());
        assert!(second.now_or_never().is_some());
        assert!(Shutdown::never().requested().now_or_never().is_none());
    }
}
