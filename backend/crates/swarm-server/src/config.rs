//! What the server is configured with: environment variables, each with a
//! default, so the panel runs as it is and is told only what differs.

use std::net::SocketAddr;
use std::path::PathBuf;

use swarm_docker::{DockerRuntime, GpuDevices};
use swarm_domain::{AccessToken, ForgeAddress, ImageReference, InvalidValue};
use swarm_github::{ApiAddress, GitHubTokenAccount};
use swarm_http::{AllowedHosts, Password};
use thiserror::Error;

/// The address the panel listens on unless `GRS_LISTEN` says otherwise.
pub const DEFAULT_LISTEN: &str = "0.0.0.0:8080";

/// The image GitHub runners run unless `GRS_GITHUB_IMAGE` says otherwise.
pub const DEFAULT_GITHUB_IMAGE: &str = "ghcr.io/actions/actions-runner:latest";

/// Seconds a runner is given to stop unless `GRS_STOP_TIMEOUT` says
/// otherwise.
pub const DEFAULT_STOP_TIMEOUT: i32 = 30;

/// The engine's socket on the host, which runners given Docker mount,
/// unless `GRS_RUNNER_DOCKER_SOCKET` says otherwise.
pub const DEFAULT_RUNNER_DOCKER_SOCKET: &str = "/var/run/docker.sock";

/// The GPUs runners given the host's are given, unless `GRS_RUNNER_GPUS`
/// says otherwise.
pub const DEFAULT_RUNNER_GPUS: &str = GpuDevices::DEFAULT;

/// Where GitHub's API is unless `GRS_GITHUB_API` says otherwise.
pub const DEFAULT_GITHUB_API: &str = ApiAddress::GITHUB;

/// Where the GitHub the panel's token is of is, unless `GRS_GITHUB_URL`
/// says otherwise.
pub const DEFAULT_GITHUB_URL: &str = GitHubTokenAccount::GITHUB;

/// The image runners given a Docker of their own run it from, unless
/// `GRS_DIND_IMAGE` says otherwise.
pub const DEFAULT_DIND_IMAGE: &str = DockerRuntime::DEFAULT_ENGINE_IMAGE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// `GRS_LISTEN`: the address and port to listen on.
    pub listen: SocketAddr,
    /// `GRS_ALLOWED_HOSTS`: the names the panel is served as, besides
    /// `localhost` and IP addresses, comma-separated. What is sent to any
    /// other name is refused.
    pub allowed_hosts: AllowedHosts,
    /// `GRS_WEB_DIR`: the directory the web panel was built into. Without
    /// one, the server is the API alone.
    pub web_dir: Option<PathBuf>,
    /// `GRS_RUNTIME`: `docker`, or `memory` to try the panel without an
    /// engine.
    pub runtime: RuntimeKind,
    /// `GRS_GITHUB_IMAGE`: the tag (or mirror) of GitHub's official image
    /// that GitHub runners run.
    pub github_image: ImageReference,
    /// `GRS_STOP_TIMEOUT`: how many seconds a runner is given to stop
    /// cleanly before it is killed.
    pub stop_timeout: i32,
    /// `GRS_RUNNER_DOCKER_SOCKET`: where the engine's socket is on the
    /// host, for runners whose jobs are given Docker to mount it.
    pub runner_docker_socket: String,
    /// `GRS_RUNNER_GPUS`: the GPUs runners given the host's are given,
    /// device files of the host and `nvidia`, comma-separated.
    pub runner_gpus: GpuDevices,
    /// `GRS_PASSWORD`: the password the panel asks for before it answers
    /// its API. Without one, it asks for none.
    pub password: Option<Password>,
    /// `GRS_GITHUB_TOKEN`: a personal access token of GitHub's, the
    /// panel's account there. Without one, the panel has none: every
    /// runner is created from a registration token a person brings.
    pub github_token: Option<AccessToken>,
    /// `GRS_GITHUB_API`: where GitHub's API is, the one place the token
    /// is sent.
    pub github_api: ApiAddress,
    /// `GRS_GITHUB_URL`: where the GitHub the token is of is, as the URLs
    /// of its runners have it. The token is used for those runners and
    /// no others.
    pub github_url: ForgeAddress,
    /// `GRS_DIND_IMAGE`: the tag (or mirror) of Docker's image of its
    /// engine in a container that runners given a Docker of their own run
    /// it from.
    pub dind_image: ImageReference,
}

/// Where runners run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeKind {
    /// A Docker engine, at `DOCKER_HOST` or the local socket.
    Docker,
    /// Memory: nothing runs, and everything is lost when the panel stops.
    Memory,
}

/// A variable set to something the server cannot run with.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("{variable} is `{value}`, which is not {expected}")]
    Invalid {
        variable: &'static str,
        value: String,
        expected: &'static str,
    },

    #[error("{variable} is not a container image: {error}")]
    InvalidImage {
        variable: &'static str,
        error: InvalidValue,
    },

    /// Said without the value, unlike the others: it is a password.
    #[error("{variable} is shorter than {minimum} characters, which is too short for a password")]
    TooShort {
        variable: &'static str,
        minimum: usize,
    },

    /// A token no forge issues. What it was set to is not repeated: it
    /// may be a token, mistyped.
    #[error("{variable} is not a token: {error}")]
    InvalidToken {
        variable: &'static str,
        error: InvalidValue,
    },
}

/// The password `GRS_PASSWORD` says, if it says one.
///
/// Taken exactly as it is set, spaces and all, and only an empty one as
/// not set: a password made of spaces is a poor one, but dropping it
/// would leave open a panel that was meant to be shut.
fn password(set: Option<String>) -> Result<Option<Password>, ConfigError> {
    match set.filter(|password| !password.is_empty()) {
        None => Ok(None),
        Some(password) => Password::new(password)
            .map(Some)
            .ok_or(ConfigError::TooShort {
                variable: "GRS_PASSWORD",
                minimum: Password::MIN_LENGTH,
            }),
    }
}

/// The panel's account on GitHub, as `GRS_GITHUB_TOKEN`, `GRS_GITHUB_API`
/// and `GRS_GITHUB_URL` say it: its token, if it has one, where GitHub's
/// API is, and where the GitHub the token is of is. `variable` finds a
/// variable that is set, and not empty.
fn github(
    variable: &impl Fn(&str) -> Option<String>,
) -> Result<(Option<AccessToken>, ApiAddress, ForgeAddress), ConfigError> {
    let token = variable("GRS_GITHUB_TOKEN")
        .map(AccessToken::new)
        .transpose()
        .map_err(|error| ConfigError::InvalidToken {
            variable: "GRS_GITHUB_TOKEN",
            error,
        })?;

    let api = variable("GRS_GITHUB_API").unwrap_or_else(|| DEFAULT_GITHUB_API.to_owned());
    let api = ApiAddress::parse(&api).ok_or(ConfigError::Invalid {
        variable: "GRS_GITHUB_API",
        value: api.clone(),
        expected: "the address of GitHub's API, such as https://api.github.com or https://github.example.com/api/v3",
    })?;

    let url = variable("GRS_GITHUB_URL").unwrap_or_else(|| DEFAULT_GITHUB_URL.to_owned());
    let url = ForgeAddress::parse(url.trim()).map_err(|_| ConfigError::Invalid {
        variable: "GRS_GITHUB_URL",
        value: url.clone(),
        expected: "the address GitHub is at, such as https://github.com or https://github.example.com",
    })?;

    Ok((token, api, url))
}

impl Config {
    /// The configuration the variables `lookup` finds say, defaults for
    /// those it does not. A variable set but empty is taken as not set.
    ///
    /// # Errors
    ///
    /// When a variable is set to something the server cannot run with.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let variable = |name: &str| lookup(name).filter(|value| !value.trim().is_empty());

        let listen = variable("GRS_LISTEN").unwrap_or_else(|| DEFAULT_LISTEN.to_owned());
        let listen = listen.parse().map_err(|_| ConfigError::Invalid {
            variable: "GRS_LISTEN",
            value: listen.clone(),
            expected: "an address and a port, such as 0.0.0.0:8080",
        })?;

        let allowed_hosts = match variable("GRS_ALLOWED_HOSTS") {
            None => AllowedHosts::default(),
            Some(names) => AllowedHosts::parse(&names).ok_or(ConfigError::Invalid {
                variable: "GRS_ALLOWED_HOSTS",
                value: names,
                expected: "host names without scheme or port, comma-separated, such as runners.example.com",
            })?,
        };

        let runtime = match variable("GRS_RUNTIME").as_deref() {
            None | Some("docker") => RuntimeKind::Docker,
            Some("memory") => RuntimeKind::Memory,
            Some(other) => {
                return Err(ConfigError::Invalid {
                    variable: "GRS_RUNTIME",
                    value: other.to_owned(),
                    expected: "docker or memory",
                });
            }
        };

        let github_image = ImageReference::new(
            variable("GRS_GITHUB_IMAGE").unwrap_or_else(|| DEFAULT_GITHUB_IMAGE.to_owned()),
        )
        .map_err(|error| ConfigError::InvalidImage {
            variable: "GRS_GITHUB_IMAGE",
            error,
        })?;

        let stop_timeout =
            match variable("GRS_STOP_TIMEOUT") {
                None => DEFAULT_STOP_TIMEOUT,
                Some(value) => value.parse().ok().filter(|seconds| *seconds >= 0).ok_or(
                    ConfigError::Invalid {
                        variable: "GRS_STOP_TIMEOUT",
                        value,
                        expected: "a number of seconds",
                    },
                )?,
            };

        let runner_docker_socket = variable("GRS_RUNNER_DOCKER_SOCKET")
            .unwrap_or_else(|| DEFAULT_RUNNER_DOCKER_SOCKET.to_owned());
        if !runner_docker_socket.starts_with('/') {
            return Err(ConfigError::Invalid {
                variable: "GRS_RUNNER_DOCKER_SOCKET",
                value: runner_docker_socket,
                expected: "an absolute path on the host, such as /var/run/docker.sock",
            });
        }

        let runner_gpus =
            variable("GRS_RUNNER_GPUS").unwrap_or_else(|| DEFAULT_RUNNER_GPUS.to_owned());
        let runner_gpus = GpuDevices::parse(&runner_gpus).ok_or(ConfigError::Invalid {
            variable: "GRS_RUNNER_GPUS",
            value: runner_gpus.clone(),
            expected: "device paths on the host or nvidia, comma-separated, such as /dev/dri",
        })?;

        let password = password(lookup("GRS_PASSWORD"))?;

        let (github_token, github_api, github_url) = github(&variable)?;

        let dind_image = ImageReference::new(
            variable("GRS_DIND_IMAGE").unwrap_or_else(|| DEFAULT_DIND_IMAGE.to_owned()),
        )
        .map_err(|error| ConfigError::InvalidImage {
            variable: "GRS_DIND_IMAGE",
            error,
        })?;

        Ok(Self {
            listen,
            allowed_hosts,
            web_dir: variable("GRS_WEB_DIR").map(PathBuf::from),
            runtime,
            github_image,
            stop_timeout,
            runner_docker_socket,
            runner_gpus,
            password,
            github_token,
            github_api,
            github_url,
            dind_image,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn config(variables: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let variables: HashMap<String, String> = variables
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        Config::from_lookup(|name| variables.get(name).cloned())
    }

    #[test]
    fn runs_on_docker_on_port_8080_with_the_official_image_unless_told_otherwise() {
        let config = config(&[]).unwrap();

        assert_eq!(config.listen, "0.0.0.0:8080".parse().unwrap());
        assert!(config.allowed_hosts.is_empty());
        assert_eq!(config.web_dir, None);
        assert_eq!(config.runtime, RuntimeKind::Docker);
        assert_eq!(
            config.github_image.as_str(),
            "ghcr.io/actions/actions-runner:latest"
        );
        assert_eq!(config.stop_timeout, 30);
        assert_eq!(config.runner_docker_socket, "/var/run/docker.sock");
        assert_eq!(config.runner_gpus.to_string(), "/dev/dri");
        assert_eq!(config.password, None);
        assert_eq!(config.github_token, None);
        assert_eq!(config.github_api.to_string(), "https://api.github.com");
        assert_eq!(config.github_url.to_string(), "https://github.com");
        assert_eq!(config.dind_image.as_str(), "docker:29-dind");
    }

    #[test]
    fn reads_every_variable_it_is_given() {
        let config = config(&[
            ("GRS_LISTEN", "127.0.0.1:9000"),
            ("GRS_ALLOWED_HOSTS", "runners.example.com, runners.lan"),
            ("GRS_WEB_DIR", "/app/web"),
            ("GRS_RUNTIME", "memory"),
            ("GRS_GITHUB_IMAGE", "ghcr.io/actions/actions-runner:2.338.2"),
            ("GRS_STOP_TIMEOUT", "60"),
            ("GRS_RUNNER_DOCKER_SOCKET", "/run/user/1000/docker.sock"),
            ("GRS_RUNNER_GPUS", "/dev/dri, /dev/kfd"),
            ("GRS_PASSWORD", "correct horse"),
            ("GRS_GITHUB_TOKEN", " ghp_EXAMPLE0TOKEN "),
            ("GRS_GITHUB_API", "https://github.example.com/api/v3/"),
            ("GRS_GITHUB_URL", "https://github.example.com"),
            ("GRS_DIND_IMAGE", "mirror.lan/docker:29.10-dind"),
        ])
        .unwrap();

        assert_eq!(config.listen, "127.0.0.1:9000".parse().unwrap());
        assert_eq!(
            config.allowed_hosts.to_string(),
            "runners.example.com,runners.lan"
        );
        assert_eq!(config.web_dir, Some(PathBuf::from("/app/web")));
        assert_eq!(config.runtime, RuntimeKind::Memory);
        assert_eq!(
            config.github_image.as_str(),
            "ghcr.io/actions/actions-runner:2.338.2"
        );
        assert_eq!(config.stop_timeout, 60);
        assert_eq!(config.runner_docker_socket, "/run/user/1000/docker.sock");
        assert_eq!(config.runner_gpus.to_string(), "/dev/dri,/dev/kfd");
        assert_eq!(config.dind_image.as_str(), "mirror.lan/docker:29.10-dind");
        assert_eq!(config.password, Password::new("correct horse"));
        assert_eq!(
            config.github_token.as_ref().map(AccessToken::expose),
            Some("ghp_EXAMPLE0TOKEN")
        );
        assert_eq!(
            config.github_api.to_string(),
            "https://github.example.com/api/v3"
        );
        assert_eq!(config.github_url.to_string(), "https://github.example.com");
    }

    #[test]
    fn never_shows_the_github_token_it_was_given_or_refused() {
        let given = config(&[("GRS_GITHUB_TOKEN", "ghp_EXAMPLE0TOKEN")]).unwrap();
        let refused = config(&[("GRS_GITHUB_TOKEN", "ghp_EXAMPLE 0TOKEN")]).unwrap_err();

        assert!(!format!("{given:?}").contains("ghp_EXAMPLE0TOKEN"));
        assert!(
            refused
                .to_string()
                .starts_with("GRS_GITHUB_TOKEN is not a token: ")
        );
        assert!(!refused.to_string().contains("ghp_EXAMPLE"), "{refused}");
        assert!(
            !format!("{refused:?}").contains("ghp_EXAMPLE"),
            "{refused:?}"
        );
    }

    #[test]
    fn takes_an_empty_variable_for_one_not_set() {
        let config = config(&[("GRS_LISTEN", ""), ("GRS_WEB_DIR", " ")]).unwrap();

        assert_eq!(config.listen, "0.0.0.0:8080".parse().unwrap());
        assert_eq!(config.web_dir, None);
    }

    #[test]
    fn says_which_variable_it_cannot_run_with() {
        for (variable, value) in [
            ("GRS_LISTEN", "8080"),
            ("GRS_ALLOWED_HOSTS", "https://runners.example.com"),
            ("GRS_ALLOWED_HOSTS", ","),
            ("GRS_RUNTIME", "podman"),
            ("GRS_STOP_TIMEOUT", "-1"),
            ("GRS_STOP_TIMEOUT", "soon"),
            ("GRS_GITHUB_IMAGE", "two words"),
            ("GRS_RUNNER_DOCKER_SOCKET", "docker.sock"),
            ("GRS_RUNNER_GPUS", "amd"),
            ("GRS_RUNNER_GPUS", ","),
            ("GRS_PASSWORD", "hunter2"),
            ("GRS_GITHUB_TOKEN", "two words"),
            ("GRS_GITHUB_API", "api.github.com"),
            ("GRS_GITHUB_API", "https://token@api.github.com"),
            ("GRS_GITHUB_URL", "github.com"),
            ("GRS_GITHUB_URL", "https://github.com/otsobide"),
            ("GRS_DIND_IMAGE", "docker dind"),
        ] {
            let error = config(&[(variable, value)]).unwrap_err();
            assert!(error.to_string().starts_with(variable), "{error}");
        }
    }

    #[test]
    fn asks_for_no_password_when_it_is_set_to_nothing() {
        let config = config(&[("GRS_PASSWORD", "")]).unwrap();

        assert_eq!(config.password, None);
    }

    #[test]
    fn takes_a_password_exactly_as_it_is_set() {
        let config = config(&[("GRS_PASSWORD", " correct horse ")]).unwrap();

        assert_eq!(config.password, Password::new(" correct horse "));
        assert_ne!(config.password, Password::new("correct horse"));
    }

    #[test]
    fn refuses_a_password_of_spaces_too_short_rather_than_run_with_none() {
        let error = config(&[("GRS_PASSWORD", "   ")]).unwrap_err();

        assert_eq!(
            error.to_string(),
            "GRS_PASSWORD is shorter than 8 characters, which is too short for a password"
        );
    }

    #[test]
    fn never_says_the_password_it_is_given() {
        let refused = config(&[("GRS_PASSWORD", "hunter2")]).unwrap_err();
        let taken = config(&[("GRS_PASSWORD", "correct horse")]).unwrap();

        assert!(!refused.to_string().contains("hunter2"), "{refused}");
        assert!(!format!("{refused:?}").contains("hunter2"), "{refused:?}");
        assert!(!format!("{taken:?}").contains("correct horse"), "{taken:?}");
    }
}
