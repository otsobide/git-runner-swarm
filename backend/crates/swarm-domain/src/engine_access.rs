use std::fmt;
use std::str::FromStr;

use crate::InvalidValue;

/// Which container engine a runner's jobs may use, if any: to build images
/// and run containers, as many workflows do.
///
/// The host's engine is its host's: jobs given it can do anything on the
/// host that root can, and what they start and leave is the host's. An
/// engine of the runner's own keeps the jobs' containers, images and
/// volumes apart from the host's, though not the jobs from the host: an
/// engine needs privileges of the host's to run. So neither is given
/// unless asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum EngineAccess {
    /// The runner's jobs have no engine to use.
    #[default]
    Isolated,
    /// The runner's jobs use the engine of the host the runner runs on.
    Host,
    /// The runner's jobs use an engine of the runner's own, which runs
    /// beside it for as long as the runner exists, and no longer.
    Own,
}

impl EngineAccess {
    pub const ALL: [EngineAccess; 3] = [
        EngineAccess::Isolated,
        EngineAccess::Host,
        EngineAccess::Own,
    ];

    /// `none`, `host` or `own`.
    pub fn as_str(self) -> &'static str {
        match self {
            EngineAccess::Isolated => "none",
            EngineAccess::Host => "host",
            EngineAccess::Own => "own",
        }
    }

    pub fn is_host(self) -> bool {
        self == EngineAccess::Host
    }

    pub fn is_own(self) -> bool {
        self == EngineAccess::Own
    }
}

impl fmt::Display for EngineAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EngineAccess {
    type Err = InvalidValue;

    /// Reads an access from its name, in any case.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        EngineAccess::ALL
            .into_iter()
            .find(|access| access.as_str().eq_ignore_ascii_case(value))
            .ok_or_else(|| {
                InvalidValue::new(
                    "engine access",
                    format!("`{value}` is not none, host or own"),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_isolated_unless_told_otherwise() {
        assert_eq!(EngineAccess::default(), EngineAccess::Isolated);
        assert!(!EngineAccess::default().is_host());
        assert!(!EngineAccess::default().is_own());
    }

    #[test]
    fn tells_the_hosts_engine_from_one_of_the_runners_own() {
        assert!(EngineAccess::Host.is_host());
        assert!(!EngineAccess::Host.is_own());
        assert!(EngineAccess::Own.is_own());
        assert!(!EngineAccess::Own.is_host());
    }

    #[test]
    fn reads_back_what_it_writes() {
        for access in EngineAccess::ALL {
            assert_eq!(access.to_string().parse(), Ok(access));
        }
        assert_eq!("HOST".parse(), Ok(EngineAccess::Host));
        assert_eq!("none".parse(), Ok(EngineAccess::Isolated));
    }

    #[test]
    fn refuses_an_access_it_does_not_know() {
        let error = "root".parse::<EngineAccess>().unwrap_err();

        assert_eq!(error.field(), "engine access");
        assert_eq!(error.reason(), "`root` is not none, host or own");
    }
}
