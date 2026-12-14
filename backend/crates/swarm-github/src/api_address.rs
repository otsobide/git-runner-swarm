use std::fmt;

use hyper::Uri;

/// Where GitHub's API is served: `https://api.github.com` for GitHub
/// itself, `https://HOST/api/v3` for a GitHub Enterprise Server.
///
/// It is where the panel's token is sent, and nowhere else is: so it is
/// an address and nothing more, with no credentials of its own, no query
/// and no fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiAddress {
    /// The address, without a trailing `/`: what every path the API has
    /// is appended to.
    base: String,
    encrypted: bool,
}

impl ApiAddress {
    /// GitHub's own API.
    pub const GITHUB: &'static str = "https://api.github.com";

    /// Reads an address written as a URL: `http` or `https`, a host, a
    /// port if it has one, and the path the API is under if it is under
    /// one. Spaces around it and a trailing `/` are ignored.
    ///
    /// `None` when it is anything else: without a scheme or with another,
    /// without a host, or with credentials, a query or a fragment.
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.contains(['#', '?', '@']) || value.chars().any(char::is_whitespace) {
            return None;
        }
        let uri: Uri = value.parse().ok()?;
        let encrypted = match uri.scheme_str()? {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        let authority = uri.authority()?;
        if authority.host().is_empty() {
            return None;
        }
        let path = uri.path().trim_end_matches('/');
        Some(Self {
            base: format!(
                "{}://{}{path}",
                if encrypted { "https" } else { "http" },
                authority.as_str().to_ascii_lowercase()
            ),
            encrypted,
        })
    }

    /// Whether what is sent there is encrypted on its way: whether the
    /// address is an `https` one.
    pub fn is_encrypted(&self) -> bool {
        self.encrypted
    }

    /// The URL of `path`, which starts with `/`, at this address.
    pub(crate) fn url_of(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }
}

impl Default for ApiAddress {
    /// GitHub's own API.
    fn default() -> Self {
        Self::parse(Self::GITHUB).expect("GitHub's own API has a valid address")
    }
}

impl fmt::Display for ApiAddress {
    /// The address as a URL, with no trailing `/`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(value: &str) -> String {
        ApiAddress::parse(value).unwrap().to_string()
    }

    #[test]
    fn is_githubs_own_unless_told_otherwise() {
        let api = ApiAddress::default();

        assert_eq!(api.to_string(), "https://api.github.com");
        assert!(api.is_encrypted());
    }

    #[test]
    fn reads_an_address_with_the_path_its_api_is_under() {
        assert_eq!(
            address("https://ghe.example.com/api/v3"),
            "https://ghe.example.com/api/v3"
        );
        assert_eq!(
            address("  HTTPS://GHE.Example.com/api/v3/ "),
            "https://ghe.example.com/api/v3"
        );
        assert_eq!(
            address("http://fake-github:8080/"),
            "http://fake-github:8080"
        );
        assert_eq!(address("http://127.0.0.1:18094"), "http://127.0.0.1:18094");
    }

    #[test]
    fn says_whether_what_is_sent_there_is_encrypted() {
        assert!(
            ApiAddress::parse("https://ghe.example.com/api/v3")
                .unwrap()
                .is_encrypted()
        );
        assert!(
            !ApiAddress::parse("http://fake-github:8080")
                .unwrap()
                .is_encrypted()
        );
    }

    #[test]
    fn writes_the_url_of_a_path_under_it() {
        let api = ApiAddress::parse("https://ghe.example.com/api/v3/").unwrap();

        assert_eq!(
            api.url_of("/orgs/otsobide/actions/runners"),
            "https://ghe.example.com/api/v3/orgs/otsobide/actions/runners"
        );
    }

    #[test]
    fn refuses_what_is_not_the_address_of_an_api() {
        for value in [
            "",
            "api.github.com",
            "ftp://api.github.com",
            "https://",
            "https:///api/v3",
            "https://token@api.github.com",
            "https://api.github.com?per_page=100",
            "https://api.github.com/#runners",
            "https://api.github.com/api v3",
        ] {
            assert_eq!(ApiAddress::parse(value), None, "{value:?} was accepted");
        }
    }
}
