# Testing

Every level of the system is tested, from a single value object to the
panel's container driven in a browser against a real Docker engine.

## Running the tests

| Command             | Runs                                                                                  | Needs          |
| ------------------- | ------------------------------------------------------------------------------------- | -------------- |
| `make test`         | All of the below, as CI runs them.                                                    | Docker         |
| `make test/backend` | `cargo fmt --check`, `cargo clippy` (warnings denied), every backend test.            | Docker         |
| `make test/web`     | The web panel's typecheck, unit and integration tests, and build.                     | —              |
| `make test/e2e`     | The end-to-end tests, then the web panel's contract test against the same panel.      | Docker, a browser |
| `make ci`           | The CI workflow itself, on this machine, with [act](https://github.com/nektos/act).   | Docker, act    |

`E2E_BROWSER_CHANNEL=chrome make test` runs the end-to-end tests in an
installed Google Chrome, rather than the Chromium Playwright downloads
(`cd e2e && npx playwright install chromium`).

## The levels

| Level       | Where                                   | What it holds                                                                                                                         |
| ----------- | --------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| Unit        | each backend crate's `src/`             | Value objects and their rules; the use cases against fakes of their ports; each adapter's translation, one function at a time.        |
| Unit        | `web/src/**/*.test.ts`                  | What the panel makes of a runner (`core/`), the HTTP gateway against a fake `fetch`, the panel's state, and each component.           |
| Integration | each backend crate's `tests/`           | The use cases with the real adapters; the Docker runtime against a real engine; the official image's script run in bash; the API through its router; the server's binary run as a process. |
| Integration | `web/src/panel.integration.test.ts`     | The whole panel, mounted with a fake gateway, and driven through the page alone, as a person would.                                    |
| Contract    | `web/src/adapters/*.contract.test.ts`   | The web panel's types and gateway, held to what a running API answers.                                                                |
| End to end  | `e2e/tests/`                            | The panel's container, built from the Dockerfile and given Docker, driven in a browser, and the runners' containers looked inside.    |

### The backend

```sh
cd backend
cargo test --workspace                       # everything but what needs Docker
cargo test --workspace -- --include-ignored  # everything
cargo test -p swarm-docker -- --include-ignored  # one crate
```

Tests that need a Docker engine are marked `#[ignore]`, so `cargo test`
passes anywhere; `make test/backend` and CI run them with
`--include-ignored`. They run `busybox:1.37` containers that sleep,
which is enough to see a container created, started, stopped, listed and
removed, or that write lines, to see their logs read and followed, and
they remove every container they create. Those of a
runner's own Docker run its engine too, a privileged container of
`docker:29-dind`, and remove it and its volumes: they need an engine
that runs privileged containers. The test of pulling takes another
image, `busybox:1.36`, which it removes from the engine, pulls, pulls
again, and removes: it needs the engine to reach Docker Hub, and no
container of that image to be left on it.

Worth knowing about:

- `swarm-application/tests/use_cases.rs` runs the use cases with the
  real GitHub image adapter and the in-memory runtime.
- `swarm-github/tests/registration_script.rs` runs the official image's
  script in bash, with stand-ins for `config.sh` and `run.sh`: that it
  registers once, passes labels and `--ephemeral` only when asked,
  hides the token from the runner, and exits as a runner that could not
  register when it cannot, even stopped while it tries.
- `swarm-github/src/activity.rs` reads logs as GitHub's runner writes
  them, case by case: which job a runner is running, if any, whatever
  the job is named and whatever else the runner wrote, its diagnostic
  log for one.
- `swarm-github/tests/account.rs` runs the account on GitHub against a
  stand-in for GitHub's API, an HTTP server each test starts: the path
  of each request, for a repository and for an organization, the token
  in its `Authorization` header and nowhere else, the runners read page
  after page, no redirect followed, and what is made of each answer
  GitHub can give. Nothing tests it against GitHub itself.
- `swarm-docker/tests/docker_runtime.rs` runs the Docker runtime against
  the engine; a runner's log followed with a container writing a line a
  second: its earlier lines, then new ones as they come, its end when
  the container stops, and, started again, the new run's lines and
  none of the old. For a runner given a Docker of its own: its engine's
  container and what it is never listed as, the volumes the two share,
  both stopped, started and removed together, nothing left by a launch
  that fails half-way, and a runner restarted once its engine was
  restarted without it.
- `swarm-server/tests/own_docker.rs` puts GitHub's real image and the
  Docker runtime together, as only the server does: a container of
  `ghcr.io/actions/actions-runner` is launched with a Docker of its
  own, without registering (its command sleeps), and what a job does
  is done by hand with the image's Docker CLI: reach the engine as the
  `runner` user, mount the work directory into a container and read
  what each wrote, reach a published port on `localhost`, find the
  image's Node in the engine. It pulls GitHub's image if Docker lacks
  it (over 2 GB), and a small image inside the runner's Docker, so it
  needs the network. No real job is run: that takes a runner
  registered with GitHub.
- `swarm-docker/src/pull_progress.rs` holds the arithmetic of how far
  along a pull is, tested on what Docker says of an image's layers:
  one of unknown size, one already there, a download begun again, and
  whole pulls as each of Docker's two image stores reports them.
- `swarm-http/tests/` drives the router with requests, against the
  in-memory runtime, and, for pulls, against one whose pulls stop part
  of the way until the test lets them go; `hosts.rs` there, with
  requests sent to names the panel is not served as, and from pages of
  other sites; `login.rs`, a panel given a password, as a browser that
  logs in and a script that sends the password ask it, and as someone
  guessing does; `forge.rs`, with a panel given an account that answers
  as each test has it; `logs.rs`, a runner's log followed as
  server-sent events, read as they arrive while the test has the runner
  log lines, picked up after where a client got to, ended by the
  server's shutdown, and downloaded.
- `swarm-server/tests/server.rs` starts the binary as a process: that it
  reads its environment, refuses bad settings and an unreachable Docker,
  refuses what is sent to another name, checks a panel's health when
  run as `healthcheck`, stops cleanly on SIGTERM, even with a runner's
  log followed, and never logs a runner's token, nor its own password, a wrong guess at it or a
  session's cookie. Given a GitHub token and a stand-in for GitHub's
  API, that it asks that API and no other with that token, replaces a
  finished runner with no one asking, and never logs its token or
  those GitHub issues it, at trace level.

### The web panel

```sh
cd web
npm ci
npm run typecheck
npm test                     # unit and integration tests
npm run test:contract        # the contract test, given a panel (below)
```

Tests run in Vitest with jsdom and Vue Test Utils. Components and the
whole panel are given a `FakeGateway` (`src/testing/fakeGateway.ts`), an
in-memory stand-in for the API that answers copies, as JSON over HTTP
would.

The contract test runs the real HTTP gateway against a running panel,
and checks what it answers has the shape the panel's types say. It is
skipped unless `GRS_API` names the panel's API:

```sh
GRS_API=http://127.0.0.1:8080/api npm run test:contract
```

It only creates (and deletes) runners of owners starting `contract-`,
and pulls no image: it asks for one the panel does not have, and
expects to be refused.

### End to end

```sh
cd e2e
npm ci
npm test
```

Before the tests, Playwright:

1. builds the stand-in runner image (`e2e/fake-runner`) as
   `git-runner-swarm-e2e-runner:latest`;
2. builds the panel from the repository's `Dockerfile` and starts it with
   `e2e/compose.yaml` (Compose project `grs-e2e`, on
   `127.0.0.1:18090`), given the host's Docker and told to run GitHub
   runners from the stand-in image;
3. starts a second panel from the same build beside it (`panel-locked`,
   on `127.0.0.1:18091`), given a password and keeping its runners in
   memory, for the tests of logging in;
4. starts, from the same file, a third panel on the same Docker
   (`127.0.0.1:18092`) given an account on GitHub, and the stand-in for
   GitHub's API it is told to ask (`e2e/fake-github`, on
   `127.0.0.1:18094`);
5. starts a fourth panel from the image of the first, on
   `127.0.0.1:18093`, told to run them from `bash:5.2`: an image Docker
   Hub has, as it does not have the stand-in one, for the tests of
   pulling.

After them, it deletes the runners the tests created and stops the
panels.

| File                  | What it tests                                                                                                     |
| --------------------- | ----------------------------------------------------------------------------------------------------------------- |
| `creating.spec.ts`    | Creating runners from the form, for a repository and for an owner, and what each registered with; a refused value pointed at in its field; a second runner of a name refused. |
| `lifecycle.spec.ts`   | Stopping, starting (without registering twice) and deleting runners, and their containers following.              |
| `filters.spec.ts`     | Runners racked by owner; searching, and filtering by owner, repository, status and label; no match, and clearing. |
| `statuses.spec.ts`    | A runner that cannot register, shown as one and stopped rather than restarted, and a runner finishing its one job. |
| `persistence.spec.ts` | Runners outliving the panel: restarted, it finds them again.                                                      |
| `logs.spec.ts`        | A runner's logs from its row: what its container wrote, each line within a second of its writing it, with its time; started again, the new run's lines, none repeated; the whole log downloaded; and why a runner failed. |
| `login.spec.ts`       | A panel given a password: its API refused, and the login form shown, to who has not logged in; a wrong password; logging in, creating a runner and logging out; a script let in by the password; the form back once the panel was restarted. |
| `jobs.spec.ts`        | The job a runner is running, said in its row and by the API; **Stop** asking first, and declined; a runner at no job stopped at once; **Delete** saying what becomes of the job; a runner that prints its diagnostic log, as GitHub's image has them do, known to be at a job, unnamed. |
| `github.spec.ts`      | The panel with an account on GitHub: a runner created with a token it asks GitHub for, removed from GitHub when deleted, shown with what GitHub says of it, and replaced after each job; and none of it on the panel without one. |
| `own-docker.spec.ts`  | A runner given a Docker of its own from the form: its engine beside it and listed as no runner, what the two share, and stopping, starting and deleting acting on both, volumes included. |
| `pulls.spec.ts`       | On the panel on `127.0.0.1:18093`: an image Docker lacks pulled from the form, which shows how far along the pull is, before the runner is created from it; an image Docker has pulled again, to update it. |

**The stand-in runner image** is laid out like GitHub's (a `runner`
user, `/home/runner`, `config.sh` and `run.sh`), so the panel's own
registration script runs unchanged, with no GitHub account, token or
network:

- `config.sh` writes the arguments it was given to `config.args` and
  "registers" by writing `.runner`, unless the token is `expired`, which
  fails the way GitHub refuses one;
- `run.sh` writes its environment to `run.env`, then runs until it is
  stopped, or, for an ephemeral runner, "takes its job" for three
  seconds and exits;
- a persistent runner registered with the label `on-a-job` "takes a
  job", `build (linux, x64)`, as soon as it listens, and runs it until
  it is stopped. It says so as GitHub's runner does (`2026-11-10
  07:09:02Z: Running job: build (linux, x64)`), which is what the panel
  tells a job by. An ephemeral runner's three seconds are less than the
  five between two of the panel's lists, so a test cannot count on
  seeing that job; this one is there however long a test takes to look;
- labelled `prints-its-log` as well, it does as every runner of GitHub's
  image does, told by the image to print its diagnostic log: 300 lines of the worker's (`[WORKER 2026-11-10 07:09:03Z INFO
  …`) follow the one naming the job, and one more each second, so the
  panel sees a job being run and no name for it.

The tests read those files inside the runners' containers, to check
what each runner was really started with. The image has no Docker CLI:
what jobs do with a Docker is not tested here, but with GitHub's image
(`swarm-server/tests/own_docker.rs`, above).

**The stand-in for GitHub's API** (`e2e/fake-github`, a few lines of
Node) answers what the panel with an account asks: it issues
registration tokens (`FAKE-REGISTRATION-TOKEN-1`, `-2`, …), lists
runners and removes them, to the panel's token and no other. Nothing
registers with it, the runners being stand-ins too: the runners it
lists are those a test has it list, under `/_fake`, where the tests
also read everything the panel asked it. So a test checks that GitHub
was asked to remove a runner, and that the token a runner registered
with is one GitHub issued. The panel without an account sees the same
runners, on the same Docker, and asks GitHub nothing.

What they cannot show is GitHub itself: that it takes the requests as
the stand-in does, and which permissions it asks of a token.

**Real runners are safe**: the tests only create, and only delete,
runners of owners starting `e2e-` (and `contract-`), so they can run on
a Docker that also holds real runners.

| Variable              | What it does                                                                                       |
| --------------------- | -------------------------------------------------------------------------------------------------- |
| `E2E_BROWSER_CHANNEL` | `chrome` to run the tests in an installed Google Chrome.                                            |
| `E2E_BASE_URL`        | A panel already running, to test instead of starting one; the test that restarts the panel is skipped, and those of logging in and of pulling, which drive panels of their own. |
| `E2E_KEEP`            | `1` to leave the panel running afterwards (as `make test/e2e` does, for the contract test).         |

On failure, Playwright keeps a trace of the failing test in
`e2e/test-results`; `npx playwright show-trace <trace.zip>` replays it.

## Continuous integration

`.github/workflows/ci.yml` runs on every push to `main` or `develop`,
every pull request, and on demand:

- **backend**: `cargo fmt --check`, `cargo clippy -D warnings`, and
  `cargo test --workspace -- --include-ignored`, with Cargo's caches
  kept between runs;
- **web**: `npm ci`, the typecheck, the tests and the build;
- **e2e**, once both have passed: the end-to-end tests in Playwright's
  Chromium, then the contract test against the same panel. On failure,
  the Playwright report and traces are uploaded as an artifact, kept for
  a week.

Jobs run on the runner the `CI_RUNS_ON` repository variable names, or on
`ubuntu-latest` without it. The e2e job and the backend's Docker tests
need a Docker engine the job can use, as GitHub's hosted runners have.

`make ci` runs the same workflow locally with act, in
`catthehacker/ubuntu:act-latest` containers that use the host's Docker.

A second workflow, `release.yml`, runs when a release is tagged: it
publishes the image to Docker Hub for amd64 and arm64, then pulls what
it published and checks it serves on both (see
[development.md](development.md#releasing)).
