//! `git-runner-swarm healthcheck`: asks the panel running beside it
//! whether it is up, for whatever runs the panel to know.
//!
//! The panel's image holds the panel and nothing else, no shell and no
//! `curl`, so the check a container is given (`HEALTHCHECK`) is the panel
//! itself, run again to ask the one that serves.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// How long the panel is given to answer. It asks Docker before it does,
/// so a Docker that hangs is a panel that is not up.
const PATIENCE: Duration = Duration::from_secs(4);

/// As much of an answer as is read: its first line says it all.
const ENOUGH: u64 = 1024;

/// Asks the panel listening on `listen` for `GET /api/health`.
///
/// # Errors
///
/// When the panel cannot be reached, does not answer in time, or answers
/// anything but `200`, as it does when it cannot reach Docker; saying
/// which, for `docker inspect` to show.
pub async fn check(listen: SocketAddr) -> Result<(), String> {
    let panel = reachable(listen);
    match timeout(PATIENCE, status(panel)).await {
        Ok(Ok(200)) => Ok(()),
        Ok(Ok(status)) => Err(format!("the panel at {panel} answered {status}")),
        Ok(Err(reason)) => Err(format!("the panel at {panel} cannot be asked: {reason}")),
        Err(_) => Err(format!(
            "the panel at {panel} did not answer in {} seconds",
            PATIENCE.as_secs()
        )),
    }
}

/// Where a panel listening on `listen` is reached from its own machine:
/// at the address itself, or at this machine's own when it listens on
/// every address.
fn reachable(listen: SocketAddr) -> SocketAddr {
    let address = match listen.ip() {
        IpAddr::V4(address) if address.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(address) if address.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        address => address,
    };
    SocketAddr::new(address, listen.port())
}

/// The status `GET /api/health` is answered with by the panel at `panel`.
async fn status(panel: SocketAddr) -> Result<u16, String> {
    let mut stream = TcpStream::connect(panel)
        .await
        .map_err(|error| error.to_string())?;
    let request = format!("GET /api/health HTTP/1.1\r\nHost: {panel}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|error| error.to_string())?;

    let mut answer = Vec::new();
    stream
        .take(ENOUGH)
        .read_to_end(&mut answer)
        .await
        .map_err(|error| error.to_string())?;
    status_of(&String::from_utf8_lossy(&answer))
        .ok_or_else(|| "what it answered is not HTTP".to_owned())
}

/// The status in an HTTP answer's first line: `HTTP/1.1 200 OK`.
fn status_of(answer: &str) -> Option<u16> {
    let mut line = answer.lines().next()?.split(' ');
    line.next().filter(|version| version.starts_with("HTTP/"))?;
    line.next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_this_machine_for_a_panel_listening_on_every_address() {
        assert_eq!(
            reachable("0.0.0.0:8080".parse().unwrap()),
            "127.0.0.1:8080".parse().unwrap()
        );
        assert_eq!(
            reachable("[::]:8080".parse().unwrap()),
            "[::1]:8080".parse().unwrap()
        );
    }

    #[test]
    fn asks_the_address_a_panel_listens_on_when_it_is_one() {
        assert_eq!(
            reachable("192.168.1.20:9000".parse().unwrap()),
            "192.168.1.20:9000".parse().unwrap()
        );
    }

    #[test]
    fn reads_the_status_an_answer_starts_with() {
        assert_eq!(
            status_of("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{}"),
            Some(200)
        );
        assert_eq!(
            status_of("HTTP/1.1 503 Service Unavailable\r\n\r\n"),
            Some(503)
        );
    }

    #[test]
    fn reads_no_status_in_what_is_not_an_answer() {
        assert_eq!(status_of(""), None);
        assert_eq!(status_of("SSH-2.0-OpenSSH_9.9"), None);
        assert_eq!(status_of("HTTP/1.1 fine"), None);
    }
}
