//! The HTTP API runners are managed through: the adapter that drives the
//! application from the web panel, or from anything else that speaks
//! JSON. It serves the panel's own files too, so one server, and one
//! container, is the whole panel.

mod api;
mod dto;
mod error;
mod hosts;
mod log_streams;
mod login;
mod shutdown;

use std::path::Path;
use std::sync::Arc;

use axum::{Router, middleware};
use swarm_application::RunnerService;
use tower_http::services::{ServeDir, ServeFile};

pub use api::api;
pub use hosts::AllowedHosts;
pub use login::Password;
pub use shutdown::Shutdown;

/// The panel's HTTP server: the API under `/api` and, given the directory
/// the web panel was built into, the panel at every other path.
///
/// A path that is no file of the panel's is answered its `index.html`, so
/// a route of the panel's own, loaded or reloaded in a browser, loads the
/// panel. Paths under `/api` are always the API's, answered in JSON even
/// when they name no endpoint.
///
/// Nothing is answered that is sent to a name the panel is not served as,
/// or from a page that is not its own: `hosts` says which names it is
/// served as besides `localhost` and IP addresses.
///
/// Given a `password`, the API is answered only to who shows they know
/// it, by logging in at `/api/session` or by sending it as a bearer
/// token; all of it but the panel's health and that endpoint, whatever
/// endpoints it comes to have. The web panel's files are answered to
/// anyone, as the page that asks for the password is one of them. Which
/// names the request carries is still checked first.
///
/// Answers that go on for as long as their client reads them, a runner's
/// log followed, end when the [`Shutdown`] the router is given as an
/// extension is asked for.
pub fn router(
    service: Arc<RunnerService>,
    web: Option<&Path>,
    hosts: AllowedHosts,
    password: Option<Password>,
) -> Router {
    let login = Arc::new(login::Login::new(password));
    let router = Router::new().nest(
        "/api",
        api(service).merge(login::routes(Arc::clone(&login))),
    );
    let router = match web {
        Some(directory) => router.fallback_service(
            ServeDir::new(directory).fallback(ServeFile::new(directory.join("index.html"))),
        ),
        None => router,
    };
    router
        .layer(middleware::from_fn_with_state(login, login::guard))
        .layer(middleware::from_fn_with_state(
            Arc::new(hosts),
            hosts::guard,
        ))
}
