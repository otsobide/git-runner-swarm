use std::fmt;

use crate::InvalidValue;

/// The secret a forge issues an account to act through its API with: for
/// GitHub, a personal access token.
///
/// Unlike a [`RegistrationToken`], which registers one runner and expires
/// within the hour, it lasts, and does whatever the account lets it do. So
/// it is never shown: its `Debug` says only that a token is there, and it
/// has no `Display`. [`AccessToken::expose`] hands it to whatever sends it
/// to the forge, which is the one place it is meant to go.
///
/// [`RegistrationToken`]: crate::RegistrationToken
#[derive(Clone, PartialEq, Eq)]
pub struct AccessToken(String);

impl AccessToken {
    /// Longer than any token a forge issues.
    pub const MAX_LENGTH: usize = 512;

    /// Spaces around the token are ignored, as a token pasted into a file
    /// often carries them.
    ///
    /// # Errors
    ///
    /// When the token is empty, longer than [`AccessToken::MAX_LENGTH`],
    /// or holds anything but visible ASCII characters, which is all a
    /// forge issues and all an HTTP header carries. The error never
    /// repeats the token.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidValue> {
        let value = value.into();
        let value = value.trim();
        if value.is_empty() {
            return Err(InvalidValue::new("access token", "it is empty"));
        }
        if value.len() > Self::MAX_LENGTH {
            return Err(InvalidValue::new(
                "access token",
                format!(
                    "it is longer than the {} characters allowed",
                    Self::MAX_LENGTH
                ),
            ));
        }
        if !value.chars().all(|c| c.is_ascii_graphic()) {
            return Err(InvalidValue::new(
                "access token",
                "it holds whitespace, or a character no token is made of",
            ));
        }
        Ok(Self(value.to_owned()))
    }

    /// The token itself, for whatever sends it to the forge that issued
    /// it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccessToken(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "github_pat_11EXAMPLE0abcdefghij_KLMNOPQRSTUVWXYZ";

    #[test]
    fn hands_over_the_token_without_the_spaces_around_it() {
        let token = AccessToken::new(format!("  {TOKEN}\n")).unwrap();

        assert_eq!(token.expose(), TOKEN);
    }

    #[test]
    fn never_shows_the_token_when_debugged() {
        let token = AccessToken::new(TOKEN).unwrap();

        let debugged = format!("{token:?}");

        assert!(!debugged.contains(TOKEN));
        assert_eq!(debugged, "AccessToken(<redacted>)");
    }

    #[test]
    fn refuses_an_empty_token() {
        assert_eq!(AccessToken::new("   ").unwrap_err().field(), "access token");
    }

    #[test]
    fn refuses_what_no_token_is_made_of_without_repeating_it() {
        for value in ["ghp_EXAM PLE", "ghp_EXAM\tPLE", "ghp_EXAMPLÉ", "ghp_\u{7}"] {
            let error = AccessToken::new(value).unwrap_err();

            assert_eq!(error.field(), "access token");
            assert!(!error.to_string().contains("ghp_"), "{error}");
        }
    }

    #[test]
    fn refuses_a_token_longer_than_any_forge_issues() {
        let long = "a".repeat(AccessToken::MAX_LENGTH + 1);

        assert!(AccessToken::new(long).is_err());
    }
}
