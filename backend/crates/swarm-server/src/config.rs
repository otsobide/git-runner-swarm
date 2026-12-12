//! What the server is configured with: environment variables, each with a
//! default, so the panel runs as it is and is told only what differs.

use std::net::SocketAddr;
use std::path::PathBuf;

use swarm_docker::GpuDevices;
use swarm_domain::{ImageReference, InvalidValue};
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

        // Taken exactly as it is set, spaces and all, and only an empty
        // one as not set: a password made of spaces is a poor one, but
        // dropping it would leave open a panel that was meant to be shut.
        let password = match lookup("GRS_PASSWORD").filter(|password| !password.is_empty()) {
            None => None,
            Some(password) => Some(Password::new(password).ok_or(ConfigError::TooShort {
                variable: "GRS_PASSWORD",
                minimum: Password::MIN_LENGTH,
            })?),
        };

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
        assert_eq!(config.password, Password::new("correct horse"));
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
