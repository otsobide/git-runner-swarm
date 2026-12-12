use std::fmt;

use crate::InvalidValue;

/// The name of a job a runner runs, as its workflow names it: `build`,
/// `test (ubuntu-24.04, 22)`, `deploy: production`.
///
/// A workflow may call a job nearly anything, so a name is checked only
/// for what showing it takes: it is not blank, it fits on one line (no
/// control character), and it is no longer than
/// [`JobName::MAX_LENGTH`]. A runner that runs no job has no `JobName`,
/// never an empty one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct JobName(String);

impl JobName {
    /// The longest name a job is shown under, in characters.
    pub const MAX_LENGTH: usize = 255;

    /// Spaces around the name are ignored, as a name read from a line of
    /// a log may carry them.
    ///
    /// # Errors
    ///
    /// When the name is blank, longer than [`JobName::MAX_LENGTH`], or
    /// holds a control character.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidValue> {
        let value = value.into();
        let value = value.trim();
        if value.is_empty() {
            return Err(InvalidValue::new("job name", "it is empty"));
        }
        let length = value.chars().count();
        if length > Self::MAX_LENGTH {
            return Err(InvalidValue::new(
                "job name",
                format!(
                    "it is {length} characters long, more than the {} allowed",
                    Self::MAX_LENGTH
                ),
            ));
        }
        if value.chars().any(char::is_control) {
            return Err(InvalidValue::new(
                "job name",
                "it holds a control character",
            ));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for JobName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_whatever_a_workflow_names_its_job() {
        for name in [
            "build",
            "Build and test",
            "test (ubuntu-24.04, 22)",
            "deploy: production",
            "déploiement / étape 2",
        ] {
            let job = JobName::new(name).unwrap();

            assert_eq!(job.as_str(), name);
            assert_eq!(job.to_string(), name);
        }
    }

    #[test]
    fn ignores_the_spaces_around_a_name() {
        assert_eq!(JobName::new("  build \t").unwrap().as_str(), "build");
    }

    #[test]
    fn takes_a_name_as_long_as_the_longest_allowed() {
        let longest = "é".repeat(JobName::MAX_LENGTH);

        assert_eq!(JobName::new(longest.clone()).unwrap().as_str(), longest);
    }

    #[test]
    fn refuses_a_name_that_could_not_be_shown_on_one_line() {
        for (name, reason) in [
            ("", "it is empty"),
            ("   ", "it is empty"),
            ("build\ntest", "it holds a control character"),
            ("build\u{1b}[31m", "it holds a control character"),
            (
                &"a".repeat(JobName::MAX_LENGTH + 1),
                "it is 256 characters long, more than the 255 allowed",
            ),
        ] {
            let error = JobName::new(name).unwrap_err();

            assert_eq!(error.field(), "job name");
            assert_eq!(error.reason(), reason, "{name:?}");
        }
    }
}
