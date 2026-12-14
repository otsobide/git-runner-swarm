use std::fmt;
use std::str::FromStr;

use crate::InvalidValue;

/// Whether a runner that takes one job is replaced once it has finished
/// it, by another of the same definition, so there is always one to take
/// the next job, and none ever starts where another has run.
///
/// Replacing a runner takes registering another, and so an account on its
/// forge to ask for the token. So it is never done unless asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Replacement {
    /// The runner is left as it finished.
    #[default]
    Never,
    /// A new runner takes its place after each job.
    AfterEachJob,
}

impl Replacement {
    pub const ALL: [Replacement; 2] = [Replacement::Never, Replacement::AfterEachJob];

    /// `never` or `after-each-job`.
    pub fn as_str(self) -> &'static str {
        match self {
            Replacement::Never => "never",
            Replacement::AfterEachJob => "after-each-job",
        }
    }

    pub fn is_after_each_job(self) -> bool {
        self == Replacement::AfterEachJob
    }
}

impl fmt::Display for Replacement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Replacement {
    type Err = InvalidValue;

    /// Reads a replacement from its name, in any case.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Replacement::ALL
            .into_iter()
            .find(|replacement| replacement.as_str().eq_ignore_ascii_case(value))
            .ok_or_else(|| {
                InvalidValue::new(
                    "replacement",
                    format!("`{value}` is neither never nor after-each-job"),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_never_unless_told_otherwise() {
        assert_eq!(Replacement::default(), Replacement::Never);
        assert!(!Replacement::default().is_after_each_job());
    }

    #[test]
    fn reads_back_what_it_writes() {
        for replacement in Replacement::ALL {
            assert_eq!(replacement.to_string().parse(), Ok(replacement));
        }
        assert_eq!("After-Each-Job".parse(), Ok(Replacement::AfterEachJob));
    }

    #[test]
    fn refuses_a_replacement_it_does_not_know() {
        let error = "always".parse::<Replacement>().unwrap_err();

        assert_eq!(error.field(), "replacement");
        assert_eq!(
            error.reason(),
            "`always` is neither never nor after-each-job"
        );
    }
}
