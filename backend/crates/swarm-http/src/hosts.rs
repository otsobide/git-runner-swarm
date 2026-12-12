//! Which requests the panel answers, by the names they carry.
//!
//! Unless it is given a password (`login.rs`), the panel has no login.
//! What keeps it to the people meant to use it is
//! where it listens: its own host alone, unless it is opened wider. That
//! does not keep out a page open in the browser of one of those people. A
//! site can point a name of its own at the panel's address (DNS
//! rebinding), and its page then asks the panel anything the panel's own
//! page could, from inside. But such a request still says the site's name
//! as the host it is sent to, and a request a page of another site sends
//! says that site as where it comes from. So a request is answered only
//! when it is sent to a name the panel is served as, and comes from no
//! page at all or from a page of the panel's.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header;
use axum::http::uri::Authority;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::error::ApiError;

/// The names the panel is served as, besides the ones every panel is:
/// `localhost`, the names under it, and any IP address, none of which
/// another site's name can be.
///
/// A panel reached by a name of its own, behind a proxy for one, is told
/// that name, or it refuses what is sent to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AllowedHosts {
    names: Vec<String>,
}

/// Why a request is not answered.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Refusal {
    /// It does not say which host it is sent to.
    NoHost,
    /// It is sent to a name the panel is not served as.
    Host(String),
    /// It comes from a page that is not the panel's.
    Origin(String),
}

impl AllowedHosts {
    /// The names `names` lists, separated by commas, in any case:
    /// `runners.example.com, runners.lan`. `None` when it lists none, or
    /// something that is not a host's name: an address with a scheme, a
    /// port or a path, for one.
    pub fn parse(names: &str) -> Option<Self> {
        let names: Vec<String> = names
            .split(',')
            .map(|name| name.trim().to_ascii_lowercase())
            .filter(|name| !name.is_empty())
            .collect();
        if names.is_empty() || !names.iter().all(|name| is_host_name(name)) {
            return None;
        }
        Some(Self { names })
    }

    /// Whether no name is listed, and the panel is served as the names
    /// every panel is alone.
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    fn lists(&self, name: &str) -> bool {
        self.names
            .iter()
            .any(|listed| listed.eq_ignore_ascii_case(name))
    }

    /// Whether to answer a request sent to `host`, as its `Host` header
    /// says, from the page `origin`, if it has an `Origin` header.
    ///
    /// The host is one the panel is served as: local, an IP address, or
    /// listed. The page is the panel's: of the host the request is sent
    /// to, of this machine, or of a listed name, which a proxy may know
    /// the panel by without passing it on as the host.
    fn admits(&self, host: Option<&str>, origin: Option<&str>) -> Result<(), Refusal> {
        let host = host.and_then(name_of).ok_or(Refusal::NoHost)?;
        if !(is_local(host) || is_address(host) || self.lists(host)) {
            return Err(Refusal::Host(host.to_owned()));
        }
        let Some(origin) = origin else {
            return Ok(());
        };
        let page = origin
            .split_once("://")
            .and_then(|(_scheme, authority)| name_of(authority));
        match page {
            Some(page) if page.eq_ignore_ascii_case(host) || is_local(page) || self.lists(page) => {
                Ok(())
            }
            _ => Err(Refusal::Origin(origin.to_owned())),
        }
    }
}

impl fmt::Display for AllowedHosts {
    /// The names, as [`AllowedHosts::parse`] reads them.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.names.join(","))
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NoHost => f.write_str("the request does not say which host it is sent to"),
            Refusal::Host(name) => write!(
                f,
                "this panel is not served as `{name}`; to reach it by that name, list the name in GRS_ALLOWED_HOSTS"
            ),
            Refusal::Origin(origin) => write!(
                f,
                "this panel takes no requests from pages of `{origin}`; if it is served there, list the name in GRS_ALLOWED_HOSTS"
            ),
        }
    }
}

/// Answers a request only if `hosts` admits it, and refuses it otherwise,
/// in JSON as the API refuses anything, whatever it asked for.
pub(crate) async fn guard(
    State(hosts): State<Arc<AllowedHosts>>,
    request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    // HTTP/2 says the host in the request's target, not in a header.
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .or_else(|| request.uri().authority().map(Authority::as_str));
    let origin = headers
        .get(header::ORIGIN)
        .map(|origin| origin.to_str().unwrap_or_default());

    match hosts.admits(host, origin) {
        Ok(()) => next.run(request).await,
        Err(refusal) => {
            tracing::warn!("refused a request: {refusal}");
            ApiError::Refused(refusal.to_string()).into_response()
        }
    }
}

/// The name in a host and its port, as a `Host` header or the address of
/// an origin writes them: `runners.example.com:8080`, `[::1]:8080`. An
/// IPv6 address keeps its brackets; a name loses the dot the root may end
/// it with.
fn name_of(host: &str) -> Option<&str> {
    let (name, port) = if host.starts_with('[') {
        let end = host.find(']')?;
        let (name, rest) = host.split_at(end + 1);
        (
            name,
            rest.strip_prefix(':')
                .or(Some(rest).filter(|rest| rest.is_empty()))?,
        )
    } else {
        host.split_once(':').unwrap_or((host, ""))
    };
    if !port.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let name = name.strip_suffix('.').unwrap_or(name);
    (!name.is_empty()).then_some(name)
}

/// Whether `name` names this machine: `localhost`, a name under it, or a
/// loopback address. Browsers never look such a name up, so no site can
/// answer for it.
fn is_local(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "localhost"
        || name.ends_with(".localhost")
        || name
            .parse::<Ipv4Addr>()
            .is_ok_and(|address| address.is_loopback())
        || ipv6(&name).is_some_and(|address| address.is_loopback())
}

/// Whether `name` is an IP address, which nobody can point elsewhere.
fn is_address(name: &str) -> bool {
    name.parse::<Ipv4Addr>().is_ok() || ipv6(name).is_some()
}

/// The IPv6 address `name` is, in its brackets.
fn ipv6(name: &str) -> Option<Ipv6Addr> {
    name.strip_prefix('[')?.strip_suffix(']')?.parse().ok()
}

/// Whether `name` is written as a host's name is: labels of letters,
/// digits, `-` and `_`, separated by dots.
fn is_host_name(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none() -> AllowedHosts {
        AllowedHosts::default()
    }

    fn listing(names: &str) -> AllowedHosts {
        AllowedHosts::parse(names).unwrap()
    }

    #[test]
    fn answers_what_is_sent_to_this_machine_by_any_of_its_names() {
        for host in [
            "localhost",
            "localhost:8080",
            "LocalHost:8080",
            "localhost.",
            "panel.localhost:8080",
            "127.0.0.1:8080",
            "[::1]:8080",
            "[::1]",
        ] {
            assert_eq!(none().admits(Some(host), None), Ok(()), "{host}");
        }
    }

    #[test]
    fn answers_what_is_sent_to_an_ip_address() {
        for host in ["192.168.1.20:8080", "10.0.0.7", "[fd00::7]:8080"] {
            assert_eq!(none().admits(Some(host), None), Ok(()), "{host}");
        }
    }

    #[test]
    fn refuses_what_is_sent_to_a_name_it_is_not_served_as() {
        for host in [
            "rebound.example:8080",
            "localhost.example",
            "notlocalhost",
            "127.0.0.1.example",
        ] {
            assert!(
                matches!(none().admits(Some(host), None), Err(Refusal::Host(_))),
                "{host}"
            );
        }
    }

    #[test]
    fn refuses_a_request_that_does_not_say_where_it_is_sent() {
        for host in [
            None,
            Some(""),
            Some(":8080"),
            Some("localhost:http"),
            Some("[::1"),
        ] {
            assert_eq!(none().admits(host, None), Err(Refusal::NoHost), "{host:?}");
        }
    }

    #[test]
    fn answers_what_is_sent_to_a_name_it_is_told_it_is_served_as() {
        let hosts = listing("runners.example.com, Runners.LAN");

        assert_eq!(hosts.admits(Some("runners.example.com"), None), Ok(()));
        assert_eq!(hosts.admits(Some("RUNNERS.example.com:8443"), None), Ok(()));
        assert_eq!(hosts.admits(Some("runners.lan"), None), Ok(()));
        assert!(matches!(
            hosts.admits(Some("other.example.com"), None),
            Err(Refusal::Host(_))
        ));
    }

    #[test]
    fn answers_its_own_pages() {
        let hosts = listing("runners.example.com");

        for (host, origin) in [
            ("localhost:8080", "http://localhost:8080"),
            ("192.168.1.20:8080", "http://192.168.1.20:8080"),
            ("runners.example.com", "https://runners.example.com"),
            // The page of a dev server, handing the API on to the panel.
            ("127.0.0.1:8080", "http://localhost:5173"),
            // A proxy that sends on its own address as the host.
            ("127.0.0.1:8080", "https://runners.example.com"),
        ] {
            assert_eq!(hosts.admits(Some(host), Some(origin)), Ok(()), "{origin}");
        }
    }

    #[test]
    fn refuses_the_pages_of_another_site() {
        for origin in [
            "https://elsewhere.example",
            "http://203.0.113.9",
            "null",
            "",
        ] {
            assert!(
                matches!(
                    none().admits(Some("localhost:8080"), Some(origin)),
                    Err(Refusal::Origin(_))
                ),
                "{origin}"
            );
        }
    }

    #[test]
    fn says_what_to_set_for_a_name_it_refuses() {
        let refused = none()
            .admits(Some("runners.example.com"), None)
            .unwrap_err();

        assert_eq!(
            refused.to_string(),
            "this panel is not served as `runners.example.com`; to reach it by that name, list the name in GRS_ALLOWED_HOSTS"
        );
    }

    #[test]
    fn reads_names_and_writes_them_back() {
        assert_eq!(
            listing(" Runners.example.com ,runners.lan,").to_string(),
            "runners.example.com,runners.lan"
        );
        assert!(none().is_empty());
        assert!(!listing("runners.lan").is_empty());
    }

    #[test]
    fn refuses_to_read_what_is_not_a_hosts_name() {
        for names in [
            "",
            ",",
            "https://runners.example.com",
            "runners.example.com:8080",
            "runners.example.com/panel",
            "two words",
            "runners..example.com",
            "*",
        ] {
            assert_eq!(AllowedHosts::parse(names), None, "{names}");
        }
    }
}
