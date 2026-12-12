//! The server as it is run: its binary started as a process, configured
//! by nothing but its environment, answering HTTP on a port of its own,
//! and stopped by a signal.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const BINARY: &str = env!("CARGO_BIN_EXE_git-runner-swarm");

/// The panel's server, started with runners kept in memory on a port the
/// system picks, plus whatever `variables` say.
struct Server {
    child: Child,
    address: String,
    log: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn start(variables: &[(&str, &str)]) -> Self {
        let mut child = command(variables).spawn().unwrap();
        let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let log = Arc::new(Mutex::new(Vec::new()));

        // The port is the one the server says it serves on.
        let address = loop {
            let line = lines
                .next()
                .expect("the server exited before it served anything")
                .unwrap();
            log.lock().unwrap().push(line.clone());
            if let Some(at) = line.find("address=") {
                break line[at + "address=".len()..].trim().to_owned();
            }
        };

        // Keep reading what it logs, so its pipe never fills.
        let rest = Arc::clone(&log);
        thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                rest.lock().unwrap().push(line);
            }
        });

        Self {
            child,
            address,
            log,
        }
    }

    fn request(&self, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
        self.request_to(&self.address, method, path, body)
    }

    /// Sends a request that says it is sent to `host`, whatever address
    /// it is really sent to: what a browser does with a name that was
    /// pointed at the panel.
    fn request_to(
        &self,
        host: &str,
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> (u16, String) {
        let mut stream = TcpStream::connect(&self.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let body = body.unwrap_or("");
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let status = response[9..12].parse().unwrap();
        let body = response
            .split_once("\r\n\r\n")
            .map(|(_, body)| body.to_owned())
            .unwrap_or_default();
        (status, body)
    }

    /// Sends SIGTERM, as `docker stop` does, and waits for the server to
    /// exit.
    fn terminate(&mut self) -> ExitStatus {
        let sent = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        self.child.wait().unwrap()
    }

    /// Whether the server logs `text` before long: what it logs of a
    /// request may be read a moment after the request is answered.
    fn logs_soon(&self, text: &str) -> bool {
        for _ in 0..100 {
            if self.logged(text) {
                return true;
            }
            thread::sleep(Duration::from_millis(50));
        }
        false
    }

    fn logged(&self, text: &str) -> bool {
        self.log
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains(text))
    }

    /// Sends a request with `headers` of its own, and answers its status,
    /// the headers it was answered with, and the body: what logging in
    /// takes, where a cookie is answered and then sent back.
    fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> (u16, String, String) {
        let mut stream = TcpStream::connect(&self.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut request = Vec::new();
        write!(
            request,
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
            self.address
        )
        .unwrap();
        for (name, value) in headers {
            write!(request, "{name}: {value}\r\n").unwrap();
        }
        let body = body.unwrap_or("");
        write!(
            request,
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        stream.write_all(&request).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let status = response[9..12].parse().unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap_or((&response, ""));
        (status, head.to_owned(), body.to_owned())
    }

    /// Logs in with `password`, and answers the session's cookie as a
    /// browser would send it back.
    fn log_in(&self, password: &str) -> Option<String> {
        let body = format!(r#"{{"password":"{password}"}}"#);
        let (_, head, _) = self.send("POST", "/api/session", &[], Some(&body));
        let cookie = head
            .lines()
            .find_map(|line| line.strip_prefix("set-cookie: "))?;
        cookie.split(';').next().map(str::to_owned)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The server's command, with an environment of its own and nothing of the
/// test's: what a container would give it.
fn command(variables: &[(&str, &str)]) -> Command {
    let mut command = Command::new(BINARY);
    command
        .env_clear()
        .env("GRS_LISTEN", "127.0.0.1:0")
        .env("GRS_RUNTIME", "memory")
        .envs(variables.iter().copied())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command
}

/// Runs `git-runner-swarm healthcheck` for a panel configured to listen on
/// `address`, as a container's health check runs it.
fn healthcheck(address: &str) -> Output {
    command(&[("GRS_LISTEN", address)])
        .arg("healthcheck")
        .output()
        .unwrap()
}

/// Runs a server that is expected not to start, and answers how it exited
/// and what it logged.
fn refused(variables: &[(&str, &str)]) -> (ExitStatus, String) {
    let output = command(variables).output().unwrap();
    (
        output.status,
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn serves_the_api_on_the_address_it_is_told() {
    let server = Server::start(&[]);

    let (status, body) = server.request("GET", "/api/health", None);

    assert_eq!(status, 200);
    assert_eq!(body, r#"{"status":"ok"}"#);
}

#[test]
fn creates_and_lists_runners_with_the_runtime_it_is_told() {
    let server = Server::start(&[]);
    let runner =
        r#"{"url":"https://github.com/otsobide/mindweaver","name":"builder","token":"AESOHC2S"}"#;

    let (created, _) = server.request("POST", "/api/runners", Some(runner));
    let (listed, body) = server.request("GET", "/api/runners?owner=otsobide", None);

    assert_eq!(created, 201);
    assert_eq!(listed, 200);
    assert!(body.contains(r#""name":"builder""#), "{body}");
    assert!(
        body.contains(r#""image":"ghcr.io/actions/actions-runner:latest""#),
        "{body}"
    );
    assert!(server.logged("runners are kept in memory"));
}

#[test]
fn runs_github_runners_from_the_image_it_is_told() {
    let server = Server::start(&[("GRS_GITHUB_IMAGE", "mirror.lan/actions-runner:2.338.2")]);

    let (_, images) = server.request("GET", "/api/images", None);

    assert!(
        images.contains(r#""image":"mirror.lan/actions-runner:2.338.2""#),
        "{images}"
    );
}

#[test]
fn serves_the_web_panel_from_the_directory_it_is_told() {
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>git-runner-swarm</title>",
    )
    .unwrap();
    let with_panel = Server::start(&[("GRS_WEB_DIR", web.path().to_str().unwrap())]);
    let without = Server::start(&[]);

    let (status, body) = with_panel.request("GET", "/", None);
    let (missing, _) = without.request("GET", "/", None);

    assert_eq!(status, 200);
    assert_eq!(body, "<title>git-runner-swarm</title>");
    assert_eq!(missing, 404);
}

#[test]
fn refuses_what_is_sent_to_a_name_it_is_not_served_as() {
    let server = Server::start(&[]);

    let (status, body) = server.request_to("rebound.example:8080", "GET", "/api/runners", None);

    assert_eq!(status, 403);
    assert!(body.contains("not served as `rebound.example`"), "{body}");
    assert!(server.logs_soon("refused a request"));
}

#[test]
fn answers_under_the_names_it_is_told_it_is_served_as() {
    let server = Server::start(&[("GRS_ALLOWED_HOSTS", "runners.example.com")]);

    let (named, _) = server.request_to("runners.example.com", "GET", "/api/runners", None);
    let (other, _) = server.request_to("other.example.com", "GET", "/api/runners", None);

    assert_eq!(named, 200);
    assert_eq!(other, 403);
    assert!(server.logged("names=runners.example.com"));
}

#[test]
fn says_a_panel_that_serves_is_healthy() {
    let server = Server::start(&[]);

    let check = healthcheck(&server.address);

    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn says_a_panel_that_is_not_there_is_unhealthy() {
    // A port nothing listens on: one the system gave out, and got back.
    let address = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();

    let check = healthcheck(&address);

    assert_eq!(check.status.code(), Some(1));
    let said = String::from_utf8_lossy(&check.stderr);
    assert!(said.contains("cannot be asked"), "{said}");
}

#[test]
fn says_a_panel_that_cannot_reach_docker_is_unhealthy() {
    // What the panel answers then, from something that answers nothing
    // else.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let answering = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut asked = [0; 1024];
        let read = stream.read(&mut asked).unwrap();
        stream
            .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        String::from_utf8_lossy(&asked[..read]).into_owned()
    });

    let check = healthcheck(&address);

    assert_eq!(check.status.code(), Some(1));
    let said = String::from_utf8_lossy(&check.stderr);
    assert!(said.contains("answered 503"), "{said}");
    let asked = answering.join().unwrap();
    assert!(asked.starts_with("GET /api/health HTTP/1.1\r\n"), "{asked}");
}

#[test]
fn refuses_to_be_run_to_do_something_it_does_not_do() {
    let output = command(&[]).arg("migrate").output().unwrap();

    assert_eq!(output.status.code(), Some(1));
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(
        said.contains("`migrate` is not something the panel does"),
        "{said}"
    );
}

#[test]
fn refuses_to_start_with_a_variable_it_cannot_run_with() {
    let (status, log) = refused(&[("GRS_RUNTIME", "podman")]);

    assert_eq!(status.code(), Some(1));
    assert!(
        log.contains("GRS_RUNTIME is `podman`, which is not docker or memory"),
        "{log}"
    );
}

#[test]
fn refuses_to_start_without_the_docker_engine_it_is_told_to_use() {
    let (status, log) = refused(&[
        ("GRS_RUNTIME", "docker"),
        ("DOCKER_HOST", "unix:///nonexistent/docker.sock"),
    ]);

    assert_eq!(status.code(), Some(1));
    assert!(log.contains("cannot be reached"), "{log}");
}

#[test]
#[ignore = "needs a Docker engine; run with --include-ignored"]
fn never_logs_a_runners_token_however_much_it_is_told_to_log() {
    // An image without bash: the runner's container is created, with the
    // token in its environment, then fails to start and is removed, which
    // leaves nothing behind whatever happens.
    let image = "busybox:1.37";
    let pulled = Command::new("docker")
        .args(["pull", "--quiet", image])
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(pulled.success());
    let token = "NEVER-LOGGED-REGISTRATION-TOKEN";
    let server = Server::start(&[
        ("GRS_RUNTIME", "docker"),
        ("GRS_GITHUB_IMAGE", image),
        ("RUST_LOG", "trace,bollard=trace"),
    ]);

    let runner = format!(
        r#"{{"url":"https://github.com/grs-test/logs","name":"log-check","token":"{token}"}}"#
    );
    let (status, body) = server.request("POST", "/api/runners", Some(&runner));
    if status == 201 {
        let id = body.split('"').nth(3).unwrap();
        server.request("DELETE", &format!("/api/runners/{id}"), None);
    }
    thread::sleep(Duration::from_millis(100));

    assert!(server.logged("TRACE"), "it logged nothing at trace level");
    assert!(
        !server.logged(token),
        "{}",
        server.log.lock().unwrap().join("\n")
    );
}

#[test]
fn stops_cleanly_when_terminated() {
    let mut server = Server::start(&[]);
    assert_eq!(server.request("GET", "/api/health", None).0, 200);

    let status = server.terminate();

    assert!(status.success(), "{status}");
    thread::sleep(Duration::from_millis(100));
    assert!(server.logged("stopping"));
    assert!(server.logged("stopped"));
}

#[test]
fn asks_for_the_password_it_is_told_before_it_answers_its_api() {
    let server = Server::start(&[("GRS_PASSWORD", "correct horse")]);

    let (refused, why) = server.request("GET", "/api/runners", None);
    let (script, _, _) = server.send(
        "GET",
        "/api/runners",
        &[("Authorization", "Bearer correct horse")],
        None,
    );
    let cookie = server.log_in("correct horse").unwrap();
    let (browser, _, _) = server.send("GET", "/api/runners", &[("Cookie", &cookie)], None);

    assert_eq!(refused, 401);
    assert!(why.contains("this panel asks for its password"), "{why}");
    assert_eq!(script, 200);
    assert!(cookie.starts_with("grs_session_"), "{cookie}");
    assert_eq!(browser, 200);
    assert!(server.logged("the panel asks for its password"));
}

#[test]
fn asks_for_no_password_unless_it_is_told_one() {
    let server = Server::start(&[("GRS_PASSWORD", "")]);

    let (status, _) = server.request("GET", "/api/runners", None);
    let (_, session) = server.request("GET", "/api/session", None);

    assert_eq!(status, 200);
    assert_eq!(session, r#"{"login":false,"authenticated":true}"#);
    assert!(!server.logged("the panel asks for its password"));
}

#[test]
fn says_a_panel_that_asks_for_a_password_is_healthy_without_giving_it() {
    let server = Server::start(&[("GRS_PASSWORD", "correct horse")]);

    let check = command(&[
        ("GRS_LISTEN", &server.address),
        ("GRS_PASSWORD", "correct horse"),
    ])
    .arg("healthcheck")
    .output()
    .unwrap();

    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn refuses_to_start_with_a_password_too_short_and_does_not_repeat_it() {
    let (status, log) = refused(&[("GRS_PASSWORD", "hunter2")]);

    assert_eq!(status.code(), Some(1));
    assert!(
        log.contains(
            "GRS_PASSWORD is shorter than 8 characters, which is too short for a password"
        ),
        "{log}"
    );
    assert!(!log.contains("hunter2"), "{log}");
}

#[test]
fn never_logs_the_password_or_a_session_however_much_it_is_told_to_log() {
    let password = "NEVER-LOGGED-PASSWORD";
    let guess = "NEVER-LOGGED-GUESS";
    let server = Server::start(&[("GRS_PASSWORD", password), ("RUST_LOG", "trace")]);

    // Everything a password or a session's token travels in: the form's
    // body, a script's header, the cookie answered and the cookie sent.
    assert_eq!(server.log_in(guess), None);
    let cookie = server.log_in(password).unwrap();
    let token = cookie.split_once('=').unwrap().1;
    for authorization in [format!("Bearer {password}"), format!("Bearer {guess}")] {
        server.send(
            "GET",
            "/api/runners",
            &[("Authorization", &authorization)],
            None,
        );
    }
    let malformed = format!(r#"{{"password":"{password}","remember":true}}"#);
    server.send("POST", "/api/session", &[], Some(&malformed));
    let (listed, _, _) = server.send("GET", "/api/runners", &[("Cookie", &cookie)], None);
    let (logged_out, _, _) = server.send("DELETE", "/api/session", &[("Cookie", &cookie)], None);
    thread::sleep(Duration::from_millis(100));

    assert_eq!((listed, logged_out), (200, 204));
    assert!(server.logged("TRACE"), "it logged nothing at trace level");
    assert!(
        server.logged("refused a wrong password"),
        "it did not log the wrong guesses at all"
    );
    for secret in [password, guess, token] {
        assert!(
            !server.logged(secret),
            "{}",
            server.log.lock().unwrap().join("\n")
        );
    }
}
