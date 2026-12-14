//! The panel: the application put together with its adapters, serving
//! its API and its web panel over HTTP.
//!
//! This is the one place that knows which adapters there are. Another
//! runner image (Gitea's, Forgejo's) is added to [`images`]; another
//! engine, to [`runtime`]; another account on a forge, to [`account`].
//!
//! Run as `git-runner-swarm healthcheck`, it serves nothing: it asks the
//! panel already serving whether it is up, and exits saying so.

mod config;
mod healthcheck;

use std::error::Error;
use std::io::IsTerminal;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use swarm_application::ports::{ForgeAccount, RunnerImage, RunnerRuntime};
use swarm_application::{RunnerImages, RunnerService};
use swarm_docker::{DockerRuntime, EngineSocket, local_socket, socket_group};
use swarm_github::{GitHubOfficialImage, GitHubTokenAccount};
use swarm_http::Shutdown;
use swarm_memory::InMemoryRuntime;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;
use tower_http::trace::TraceLayer;
use tracing_subscriber::EnvFilter;

use crate::config::{Config, RuntimeKind};

/// What the panel is run to do, as its one argument says.
enum Command {
    /// Serve the panel: what it does given no argument.
    Serve,
    /// Ask the panel that serves whether it is up.
    Healthcheck,
}

impl Command {
    fn from_arguments(mut arguments: impl Iterator<Item = String>) -> Result<Self, String> {
        match (arguments.next().as_deref(), arguments.next()) {
            (None, _) => Ok(Command::Serve),
            (Some("healthcheck"), None) => Ok(Command::Healthcheck),
            (Some(other), _) => Err(format!(
                "`{other}` is not something the panel does: it serves when given no argument, and checks the one serving when given `healthcheck`"
            )),
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match Command::from_arguments(std::env::args().skip(1)) {
        Ok(Command::Serve) => serve().await,
        Ok(Command::Healthcheck) => check().await,
        Err(unknown) => {
            eprintln!("{unknown}");
            ExitCode::FAILURE
        }
    }
}

/// Asks the panel serving with this configuration whether it is up, and
/// says why when it is not, where `docker inspect` shows it.
async fn check() -> ExitCode {
    let checked = match Config::from_lookup(|name| std::env::var(name).ok()) {
        Ok(config) => healthcheck::check(config.listen).await,
        Err(error) => Err(error.to_string()),
    };
    match checked {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("{reason}");
            ExitCode::FAILURE
        }
    }
}

async fn serve() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(log_filter())
        // Colours for a person at a terminal, plain text for `docker logs`.
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr)
        .init();

    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// What the panel logs: what `RUST_LOG` asks for, `info` when it asks for
/// nothing, but never the Docker client below `info`, whatever it asks:
/// from `debug` on, the client logs the bodies it sends Docker and gets
/// back, and a runner's container holds its registration token.
fn log_filter() -> EnvFilter {
    EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info"))
        .add_directive(
            "bollard=info"
                .parse()
                .expect("a valid directive for the Docker client"),
        )
}

/// How often the panel sets right what runners have done on their own:
/// replaces those done with their job, and stops those restarted after
/// they could not register. Often enough for a replaced runner to be
/// back before the next job is likely to want it, and seldom enough to
/// cost Docker a list of its containers and nothing more.
const RECONCILE_EVERY: Duration = Duration::from_secs(10);

/// How long the panel, asked to stop, waits for what it is setting right
/// to be done: a runner being replaced is better launched and removed
/// than left half done, but `docker stop` waits ten seconds and no more.
const RECONCILE_STOPS_WITHIN: Duration = Duration::from_secs(5);

async fn run() -> Result<(), Box<dyn Error>> {
    let config = Config::from_lookup(|name| std::env::var(name).ok())?;

    let service = RunnerService::new(runtime(&config).await?, images(&config));
    let service = Arc::new(match account(&config)? {
        Some(account) => service.with_account(account),
        None => service,
    });
    // What stops the server ends the logs it serves followed, which would
    // otherwise keep it from ever finishing what it serves.
    let shutting_down = Shutdown::on(shutdown());
    let router = swarm_http::router(
        service.clone(),
        config.web_dir.as_deref(),
        config.allowed_hosts.clone(),
        config.password.clone(),
    )
    .layer(Extension(shutting_down.clone()))
    .layer(TraceLayer::new_for_http());
    if !config.allowed_hosts.is_empty() {
        tracing::info!(
            names = %config.allowed_hosts,
            "the panel is served as these names, besides localhost and IP addresses"
        );
    }
    if config.password.is_some() {
        tracing::info!("the panel asks for its password before it answers its API");
    }

    let listener = TcpListener::bind(config.listen).await?;
    tracing::info!(address = %listener.local_addr()?, "serving the panel");
    let (stop, stopping) = watch::channel(false);
    let reconciling = tokio::spawn(reconcile(service, stopping));
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            shutting_down.requested().await;
            // Dropped or sent, the reconciling ends: nothing more to tell.
            let _ = stop.send(true);
        })
        .await?;
    if tokio::time::timeout(RECONCILE_STOPS_WITHIN, reconciling)
        .await
        .is_err()
    {
        tracing::warn!(
            "stopped while setting runners right: it is taken up again at the next start"
        );
    }
    tracing::info!("stopped");
    Ok(())
}

/// Sets runners right now and then, for as long as the panel serves: see
/// [`RunnerService::reconcile`]. It is what happens with no one looking
/// at the panel, so it runs whether or not the panel has an account on
/// any forge. Asked to stop, it finishes what it is doing first.
///
/// A runtime that cannot be asked is said so once, when it starts, not
/// every few seconds for as long as it lasts.
async fn reconcile(service: Arc<RunnerService>, mut stopping: watch::Receiver<bool>) {
    let mut every = tokio::time::interval(RECONCILE_EVERY);
    every.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut failing: Option<String> = None;
    loop {
        tokio::select! {
            _ = every.tick() => {}
            _ = stopping.changed() => return,
        }
        match service.reconcile().await {
            Ok(()) => {
                if failing.take().is_some() {
                    tracing::info!("runners are looked after again");
                }
            }
            Err(error) => {
                let reason = error.to_string();
                if failing.as_ref() != Some(&reason) {
                    tracing::warn!(
                        "runners are not looked after for now, neither replaced after their job nor stopped when they cannot register: {reason}"
                    );
                    failing = Some(reason);
                }
            }
        }
    }
}

/// Where runners run, as the configuration says. Docker is checked to
/// answer before the panel serves anything, so a panel that cannot reach
/// it says so once, at start, rather than on every request.
async fn runtime(config: &Config) -> Result<Arc<dyn RunnerRuntime>, Box<dyn Error>> {
    match config.runtime {
        RuntimeKind::Docker => {
            let docker = DockerRuntime::connect()?
                .with_stop_timeout(config.stop_timeout)
                .with_engine_socket(engine_socket(config))
                .with_gpus(config.runner_gpus.clone())
                .with_engine_image(config.dind_image.clone());
            docker.ping().await.map_err(|error| {
                format!("{error}; is the Docker socket mounted into the panel's container?")
            })?;
            tracing::info!(
                gpus = %config.runner_gpus,
                "runners run on Docker; those given the host's GPUs are given these"
            );
            tracing::info!(
                image = %config.dind_image,
                "runners given a Docker of their own run it from this image"
            );
            Ok(Arc::new(docker))
        }
        RuntimeKind::Memory => {
            tracing::warn!(
                "runners are kept in memory: none of them runs, and all are lost when the panel stops"
            );
            Ok(Arc::new(InMemoryRuntime::new()))
        }
    }
}

/// The engine's socket as runners given Docker get it: the path on the
/// host the configuration says, and the group owning the socket this
/// panel reaches the engine at, which is the same socket when the panel
/// is given the host's, as `compose.yaml` gives it.
fn engine_socket(config: &Config) -> EngineSocket {
    let group = local_socket(std::env::var("DOCKER_HOST").ok().as_deref())
        .and_then(|path| socket_group(&path));
    if let Some(group) = group {
        tracing::info!(
            socket = config.runner_docker_socket,
            group,
            "runners given Docker mount its socket and join its group"
        );
    } else {
        tracing::warn!(
            socket = config.runner_docker_socket,
            "the group of Docker's socket is unknown: runners given Docker may be refused its use"
        );
    }
    EngineSocket::new(config.runner_docker_socket.clone(), group)
}

/// The images runners can be created from, each forge's default first.
fn images(config: &Config) -> RunnerImages {
    RunnerImages::new([
        Arc::new(GitHubOfficialImage::new(config.github_image.clone())) as Arc<dyn RunnerImage>,
    ])
}

/// The account the panel has on GitHub, if it is given a token: what it
/// asks GitHub with for registration tokens, for what GitHub says of
/// each runner, and to forget the runners it deletes. Without a token it
/// has none, and asks GitHub nothing.
fn account(config: &Config) -> Result<Option<Arc<dyn ForgeAccount>>, Box<dyn Error>> {
    let Some(token) = &config.github_token else {
        return Ok(None);
    };
    let account =
        GitHubTokenAccount::new(token, config.github_api.clone(), config.github_url.clone())?;
    tracing::info!(
        api = %config.github_api,
        runners = %config.github_url,
        "the panel has an account on GitHub: it asks GitHub for registration tokens, has it forget the runners it deletes, and shows what it says of each"
    );
    if !config.github_api.is_encrypted() {
        tracing::warn!(
            api = %config.github_api,
            "the token of the panel's account on GitHub is sent unencrypted, to an API that is not an https one"
        );
    }
    Ok(Some(Arc::new(account)))
}

/// Resolves when the panel is asked to stop: Ctrl-C, or the SIGTERM
/// `docker stop` sends. Requests under way are finished first, and logs
/// followed are ended; runners are left as they are, running on without
/// the panel.
async fn shutdown() {
    let interrupt = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::warn!("cannot listen for Ctrl-C: {error}");
            std::future::pending::<()>().await;
        }
    };
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::warn!("cannot listen for SIGTERM: {error}");
                std::future::pending::<()>().await;
            }
        }
    };
    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
    tracing::info!("stopping");
}
