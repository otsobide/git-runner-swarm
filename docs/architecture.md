# Architecture

How git-runner-swarm is put together, and why. For how to work on it,
see [development.md](development.md); for adding another runner image,
forge or engine, see [extending.md](extending.md).

## The whole

One container serves both halves of the panel:

- **the backend**, a Rust server that answers a JSON API under `/api`
  and drives the host's Docker engine through its socket;
- **the web panel**, a Vue application built to static files that the
  same server serves at every other path.

```
 browser ──HTTP──▶ ┌──────────── panel container ────────────┐
                   │  git-runner-swarm (Rust)                 │
                   │   /api/*   JSON API                      │──Docker API──▶ Docker engine
                   │   /*       web panel (Vue, static files) │  (unix socket)      │
                   └──────────────────────────────────────────┘                    ▼
                                                                         runner containers
                                                                         (one per runner)
```

There is no database. A runner *is* a container: its definition (URL,
name, labels, …) is written into the container's labels when the
container is created, and every list of runners is a list of the
containers carrying those labels. The panel can be stopped, upgraded or
deleted, and the runners carry on; a new panel finds them again.

## The backend: hexagonal, one crate per layer

The backend is written against **ports**, interfaces the application
defines for what it needs from outside, and everything outside is an
**adapter** of one: the Docker engine, a runner image, HTTP. Each layer
is its own crate in a Cargo workspace (`backend/`), so the compiler
enforces which way dependencies point. The domain depends on nothing, the
application only on the domain, and the adapters on the application.

```
                 ┌──────────────── swarm-server ────────────────┐
                 │   reads the configuration, puts it together   │
                 └───────────────────────────────────────────────┘
  driving                                                         driven
  ┌────────────┐     ┌─────────────────────────────────┐     ┌─────────────────┐
  │ swarm-http │ ──▶ │ swarm-application               │ ──▶ │ swarm-docker    │ RunnerRuntime
  │  API + web │     │  RunnerService (the use cases)  │     │ swarm-memory    │
  └────────────┘     │  ports: RunnerRuntime,          │     ├─────────────────┤
                     │         RunnerImage,            │ ──▶ │ swarm-github    │ RunnerImage,
                     │         ForgeAccount            │     │                 │ ForgeAccount
                     │ swarm-domain                    │     └─────────────────┘
                     │  value objects, Runner, filters │
                     └─────────────────────────────────┘
```

| Crate               | Layer                          | Depends on                                     |
| ------------------- | ------------------------------ | ---------------------------------------------- |
| `swarm-domain`      | domain                         | nothing but `thiserror` and `uuid`             |
| `swarm-application` | application: use cases, ports  | `swarm-domain`, `tracing`                      |
| `swarm-docker`      | driven adapter: runtime        | `swarm-application`, `bollard`                 |
| `swarm-memory`      | driven adapter: runtime        | `swarm-application`                            |
| `swarm-github`      | driven adapters: image, account | `swarm-application`, `hyper`, `rustls`         |
| `swarm-http`        | driving adapter: API, web      | `swarm-application`, `axum`, `tower-http`, `uuid`, `tokio` |
| `swarm-server`      | composition root (the binary)  | all of the above, `tokio`, `tracing`           |

### `swarm-domain`: what a runner is

Every value a runner is made of is a **value object**: a type that can
only be built valid, so a `RunnerName` in hand is a valid name, and no
code past the edge checks it again. Each is built with `new` (or
`parse`) and refuses invalid input with one shared error,
`InvalidValue { field, reason }`. The API passes `field` on to the web
panel, which uses it to mark the input at fault.

| Value object        | What it holds                                   | Rules                                                                                     |
| ------------------- | ----------------------------------------------- | ----------------------------------------------------------------------------------------- |
| `RunnerId`          | a runner's id                                   | a UUID, generated at creation                                                             |
| `RunnerName`        | what the forge lists the runner as              | 1–64 letters, digits, `-`, `_` or `.`; compared ignoring case                            |
| `RunnerLabel`       | one extra label                                 | 1–100 letters, digits, `-`, `_` or `.`                                                   |
| `RunnerLabels`      | a runner's extra labels                         | duplicates (ignoring case) dropped; written comma-separated                               |
| `OwnerName`         | a user or organization                          | 1–64 letters, digits, `-`, `_` or `.`                                                    |
| `RepositoryName`    | a repository                                    | 1–100 letters, digits, `-`, `_` or `.`; not `.` or `..`                                  |
| `ForgeAddress`      | where a forge is                                | `http` or `https`, a hostname or IPv4 address, an optional port, no path or credentials   |
| `RunnerScope`       | what a runner serves: an owner or a repository  | read from a URL with one path segment (owner) or two (repository); `.git` and `/` dropped |
| `RegistrationToken` | the token a runner registers with               | 1–512 characters, no whitespace; its `Debug` output is redacted                           |
| `AccessToken`       | the token the panel's account on a forge acts with | 1–512 visible ASCII characters; its `Debug` output is redacted                         |
| `ImageReference`    | a container image                               | 1–512 characters, no whitespace                                                           |
| `Forge`             | which forge                                     | `github` (Gitea and Forgejo to come)                                                      |
| `RunnerLifecycle`   | how many jobs a runner takes                    | `persistent` (job after job) or `ephemeral` (one job)                                     |
| `CpuLimit`          | the most CPUs a runner may use                  | 0.01 to 1024 CPUs, to a thousandth; kept exactly, in thousandths                          |
| `MemoryLimit`       | the most memory a runner may use                | a size as Docker writes one (`512m`, `4g`); at least 6 MiB                                |
| `RunnerLimits`      | a runner's limits                               | a CPU limit and a memory limit, each optional                                             |
| `EngineAccess`      | which engine jobs may use, if any               | `none` (the default), `host` for the host's, or `own` for one of the runner's own         |
| `GpuAccess`         | whether jobs may use the host's GPUs            | `none` (the default) or `host`                                                            |
| `Replacement`       | whether a runner is replaced once its job is done | `never` (the default) or `after-each-job`                                               |
| `LogTail`           | how many of a runner's latest log lines to read | 1 to 5000 lines, 200 unless asked                                                         |
| `LogLine`           | one line a runner logged                        | its text, the output it went to (`stdout` or `stderr`), and when it was logged, if known  |
| `LogTime`           | when a line was logged                          | an instant to the nanosecond, read as RFC 3339 writes it with any offset; kept in UTC     |
| `LogCursor`         | where a reader of a log has got to              | the time of the last line it has, and how many lines of that very time; `<time>/<count>`  |
| `RunnerStatus`      | what its container is doing                     | `created`, `running`, `restarting`, `paused`, `exited` or `dead`                          |
| `JobName`           | the job a runner is running                     | 1–255 characters on one line, whatever its workflow names it; never blank                 |

Built from these:

- `RunnerDefinition`: what a runner was created as (id, forge, scope,
  name, labels, lifecycle, limits, engine access, GPU access, replacement), and the rule across runners: two runners
  **conflict** when they would register under the same name in the same
  scope, since the forge would let the second replace the first.
  `with_id` makes the runner one is replaced by: the same definition
  under another id.
- `Runner`: a definition plus what the runtime says of it now: image,
  status, exit code, creation time. A runner whose container exited
  with 78 **could not register**: the one code every runner image's
  command keeps for that, so the panel can tell such a runner from one
  that failed at its work. A runner taking one job whose container
  exited with 0 **finished its job**, which is the runner to replace,
  when it is to be. And whether it is **busy**, running a job, with the
  job's name when that could be told too: only a running runner is, and
  it is not the runtime that says so (see
  [what a runner is doing](#what-a-runner-is-doing)).
- `RunnerFilter`: which runners a list asks for (forge, owner,
  repository, scope kind, status, label, free text), and whether one
  runner matches.

### `swarm-application`: the use cases and their ports

`RunnerService` holds one method per use case: `create`, `list`,
`get`, `start`, `stop`, `delete`, `logs`, `follow_logs`, `whole_log`,
`health`, `forge_views`, `reconcile`, `image_states` and `pull_image`.
It needs two things from outside, and can use a third, declared as
ports (`swarm_application::ports`):

```rust
/// Where runners run and are kept.
#[async_trait]
pub trait RunnerRuntime: Send + Sync {
    async fn ping(&self) -> Result<(), RuntimeError>;
    async fn ensure_image(&self, image: &ImageReference) -> Result<(), RuntimeError>;
    async fn launch(&self, runner: &RunnerDefinition, spec: &LaunchSpec) -> Result<Runner, RuntimeError>;
    async fn list(&self) -> Result<Vec<Runner>, RuntimeError>;
    async fn find(&self, id: RunnerId) -> Result<Option<Runner>, RuntimeError>;
    async fn start(&self, id: RunnerId) -> Result<(), RuntimeError>;
    async fn stop(&self, id: RunnerId) -> Result<(), RuntimeError>;
    async fn remove(&self, id: RunnerId) -> Result<(), RuntimeError>;
    async fn logs(&self, id: RunnerId, tail: LogTail) -> Result<Vec<LogLine>, RuntimeError>;
    async fn has_image(&self, image: &ImageReference) -> Result<bool, RuntimeError>;
    async fn pull_image(&self, image: &ImageReference, progress: &(dyn Fn(PullProgress) + Send + Sync)) -> Result<(), RuntimeError>;
    async fn stream_logs(&self, id: RunnerId, read: LogRead) -> Result<LogLines, RuntimeError>;
}

/// How to start a container of one image so the runner in it registers.
pub trait RunnerImage: Send + Sync {
    fn key(&self) -> &str;
    fn description(&self) -> &str;
    fn forge(&self) -> Forge;
    fn image(&self) -> &ImageReference;
    fn launch_spec(&self, runner: &RunnerDefinition, token: &RegistrationToken) -> LaunchSpec;
    fn activity(&self, log: &[LogLine]) -> RunnerActivity;
}

/// A forge, through an account the panel has on it. Optional.
#[async_trait]
pub trait ForgeAccount: Send + Sync {
    fn forge(&self) -> Forge;
    fn address(&self) -> &ForgeAddress;
    async fn registration_token(&self, scope: &RunnerScope) -> Result<RegistrationToken, ForgeError>;
    async fn runners(&self, scope: &RunnerScope) -> Result<Vec<ForgeRunner>, ForgeError>;
    async fn remove_runner(&self, scope: &RunnerScope, name: &RunnerName) -> Result<(), ForgeError>;
}
```

`stream_logs` reads a runner's log as a stream of its lines (`LogLines`),
as a `LogRead` says: the latest lines or every one, leaving out those
logged before a time, and, following, going on with each line as it is
logged until the runner stops. A stream rather than a list, so a long
log is never held whole, and a line can come the moment it is logged.

A `LaunchSpec` is everything an image needs its container started with:
the image, the command, the environment (each variable plain or
**secret**, a secret's value redacted from `Debug` output and logs), and
a restart policy. The runtime knows nothing of any image, and the
images know nothing of Docker.

It also says what a runner of the image and an engine of its own have
to share, as an `OwnEngine`, for the runners given one: the directories
both hold, the same files at the same path (`shared`); those the engine
is given a copy of (`copied`); where the runner's Docker CLI looks for
the engine's socket, and the group it is for; and the user the runner
runs as. Where a runner works and as whom is its image's to know, and
how to share a directory is the runtime's: neither knows the other's
half. An image whose runners cannot be given an engine says `None`.

`RunnerImages` holds the images runners can be created from, by key,
and picks a forge's default when a request names none. It also finds
the image that knows a runner already there (`for_runner`), whose
container records its forge and the image it runs, not an adapter's
key: the adapter of that forge running that image, or the forge's
default when none does, as for a runner created before the panel was
told another tag.

A `ForgeAccount` is what the panel can ask a forge itself, rather than
a person: a registration token for a scope, the runners the forge lists
there (each with its name, whether it is online, whether it is busy),
and to forget one by its name. A service has none unless it is given
one (`RunnerService::with_account`), and every use case works without:
`create` then needs a token given, `delete` tells the forge nothing,
and `forge_views` answers nothing. An account says which forge it is
on and where that forge is, and is asked only about runners there: a
runner of the same kind of forge served at another address is never
named to it. The
port is where another way of holding an account, a GitHub App for one,
would be another adapter. `ForgeError` says why a forge did not do
what was asked: the token refused, and what it must be allowed; the
scope not found; the forge out of reach; or anything else.

What a forge says of the runners is remembered for a short while
(`forge_view.rs`), so listing them, which the panel does every five
seconds, asks the forge once for each scope and then not again for 30
seconds: a GitHub token is answered 5000 requests an hour, which
asking on every list would spend on seven scopes. After the panel
itself changes a runner of a scope, the forge is asked afresh, and its
word kept five seconds only for the next half minute, since a runner
just created registers within seconds. A forge that does not answer is
remembered as well, not asked again at once, and logged once.

Two rules live in the use cases, as no adapter could hold them:

- **Runners are created one at a time.** A name is found free and then
  taken, and of two runners asked for at once under one name both would
  find it free; the service holds a lock from the one to the other.
- **A runner that could not register is stopped, not restarted.** A
  persistent runner's restart policy starts it again whenever it exits,
  which is what brings it back after a crash or a reboot, and would
  have one that cannot register ask its forge the same thing for ever.
  Docker cannot tell the two apart, so `list` stops any runner it finds
  being restarted after exiting with 78, and lists it as it then is.
  So does `reconcile`, which the server calls every ten seconds, panel
  open or not: such a runner loops for a few seconds at most.
- **A runner to be replaced is replaced once it has finished its
  job.** `reconcile` finds the runners whose definition says so and
  whose container exited with 0, and for each: asks the forge for a
  token, then, under the lock runners are created under and if the
  runner is still there and still finished, launches another of the
  same definition under a new id, and removes the finished one. In
  that order, so a forge that issues no token costs no runner (the
  finished one stays and is tried again), and one slow to answer keeps
  no one from creating a runner meanwhile. For as long as
  both exist, two of the panel's runners go by one name in one scope,
  the one case they do; a finished runner found with a newer one of its
  name beside it (the panel stopped between the two steps) is only
  removed. A runner that exited with anything else, 78 included, is
  left as it is: another in its place would likely do the same, for
  ever. There is no pool: N runners replaced after each job are N
  runners always there.

**Pulling an image is a use case of its own**, apart from creating a
runner, so that no request lasts the minutes a pull takes.
`pull_image` notes that the image is being pulled, and hands back the
pull itself: an `ImagePullJob`, a future for its caller to run. The
application starts no task, having no async runtime to start one on,
and a pull must outlive the request that asked for it; so it is the
HTTP adapter that runs it, in a task of its own. As it runs, the pull
keeps how far along it is, a `PullProgress` (hundredths of the way, or
not known), and, at its end, why it failed if it did. `image_states`
answers each image with that, and with whether the runtime has it. A
pull asked for while the image is being pulled is that same pull, and
`create` waits for one under way before it makes sure of its image.

Pulls are the one thing kept in the service's memory rather than in
Docker. Docker keeps images, and nothing of a pull under way, nor of
one that failed; and a pull lives on the connection of the panel that
asked Docker for it, and ends with that panel. So a panel started again
has forgotten its pulls, and loses nothing by it: what they fetched is
in Docker, and whether an image is there is asked of Docker each time.

Following a runner's log (`follow_logs`) says with each line where a
reader who has it got to, a `LogCursor`; given one, it leaves out every
line that reader has: those logged before it, and as many of its very
time as it counts. That is how a reader whose connection dropped, or
who follows a runner started again, is given no line twice, whatever
the runtime: the runtime is asked only for the lines since the cursor's
time, which an engine can give.

`RunnerError` says why a use case failed: no such runner, the name is
taken in that scope, no such image, an image of another forge, no image
for the forge, a token needed with no account to ask for one, a runner
that cannot be replaced (it takes job after job, or there is no
account), a `ForgeError`, or a `RuntimeError` (the engine unreachable,
an image it could not pull, a container it could not create or start).

`testing.rs` holds a fake runtime, a fake image and a fake account for
the use cases' own unit tests.

#### What a runner is doing

Which job a runner is running, GitHub knows, and the panel is given
nothing to ask it with. The runner knows too, and says so in what it
logs, which the runtime keeps. So neither port knows it alone, and the
use cases put it together: `list`, `get`, `start` and `stop` read the
end of a running runner's log from the runtime (`logs`), and ask the
runner's image what it says (`activity`), since how a runner words it is
its own program's business. The image answers with a `RunnerActivity`:

| Answer          | What it means                                                                          |
| --------------- | -------------------------------------------------------------------------------------- |
| `Running(job)`  | The last thing the lines tell is that the runner is at a job: this one, or, with no name, one it named before them. |
| `Idle`          | The last thing they tell is that it runs none: it waits, or is stopping or starting.   |
| `FurtherBack`   | They do not tell: whatever would, the runner wrote before them.                        |
| `Untold`        | A runner of this image never says, so no more of its log would tell.                   |

This is what a list costs now: one more question to the runtime for
each running runner the filter matches, every time, and the panel lists
every five seconds. So it is kept small:

- **Only running runners are asked about.** No other runs a job, which
  the domain holds too: a `Runner` that is not running is never busy.
- **The logs are read at once**, not one after the other
  (`futures_util::future::join_all`), as the runtime inspects its
  containers.
- **As little of each log is read as tells**: its last 200 lines first
  (`LogTail::DEFAULT_LINES`, what showing a log reads). A runner writes
  a few lines a job, so the last that tells is among them; one that
  prints its diagnostic log (below) writes several lines every ten
  seconds while at a job, and some ninety as a job ends before it goes
  quiet, so what tells is among them too.
- **That is likely, not promised**, and a runner said to be idle while
  it deploys is one stopped without a question. So when the image
  answers `FurtherBack` and the log holds more than was read, five
  times as much is read, and again: 200 lines, 1000, then 5000, the
  most a log is ever read at once (`LogTail::MAX_LINES`). A runner
  whose last 5000 lines do not tell is listed as running no job. An
  image that answers `Untold` has its runners' logs read once, and no
  further.
- **A job's name is not gone looking for.** A runner seen at a job it
  named before the lines read (below) wrote thousands of lines since:
  reading back for the name would find it for the job's first seconds
  alone, at the price of 5000 lines of every such runner on every list.
  That it is at a job is what is asked before it is stopped, and that is
  told.
- **A log that cannot be read is a runner listed as running no job**,
  never a list that fails: the runner may have been deleted since it
  was listed.

`busy: false` in the API is therefore "no job, or none that could be
told", and nothing tells the two apart.

### `swarm-docker`: runners as Docker containers

The `RunnerRuntime` adapter for a Docker engine, through `bollard`.

- **Connection**: as the Docker CLI connects, at `DOCKER_HOST` or the
  local socket; `ping` is called at start, so a panel that cannot reach
  Docker says so once and exits.
- **Images**: pulled by name and tag (`latest` when a reference has no
  tag, since asking for a bare name pulls every tag), or by digest: when
  the engine lacks the image a runner is created from, and whenever a
  pull is asked for, which is how an image whose tag has moved is
  brought up to date.
- **How far along a pull is**: Docker says only what becomes of each
  layer, so one figure is made of that (`pull_progress.rs`): the share
  of the layers' work that is done, half of a layer for its download
  and half for its extraction, a layer Docker has already as done.
  Every layer counts the same, since Docker says a layer's size only
  once it downloads it: a figure in bytes would be unknown for most of
  a pull, and fall back as sizes came to be known. It never goes
  backwards, and is not known until Docker starts on a layer.
- **Containers**: named `git-runner-swarm-<id>`, created with the spec's
  command, environment and restart policy, with Docker's `init` as
  PID 1 (to reap what jobs leave behind and pass signals on), and with
  the runner's definition in its labels (below). A container that fails
  to start is removed, so a failed create leaves nothing behind.
- **Lists**: every container labelled `git-runner-swarm.managed=true`;
  one whose labels cannot be read back is skipped, with a warning. The
  engine of a runner's own is not labelled so, and is never listed.
- **State**: Docker's container state, as a `RunnerStatus`; the exit code
  is kept for `exited`, `restarting` and `dead` containers, so a runner
  that keeps failing shows why.
- **Stop**: `docker stop` with the configured timeout (`GRS_STOP_TIMEOUT`).
  Starting a running runner or stopping a stopped one is not an error.
  The engine of a runner's own is started before it and stopped after
  it.
- **Remove**: forced, with the container's anonymous volumes, then the
  engine of the runner's own and the volumes the two shared.
- **Logs**: asked for with Docker's time before each line, which is
  read off and kept apart from the text; a line Docker gives no time is
  taken as it is. A line longer than 16 KiB Docker logs in parts, each
  sent as a frame of its own, and they are joined (`log_lines.rs`), even
  with lines of the other output between them, up to a megabyte.
  Followed, the log is Docker's own following, which ends when the
  container stops. Docker counts `since` in whole seconds, so the lines
  of that second logged before the time asked for are left out after.
- **Errors**: a 404 from the engine is a runner that does not exist;
  failing to connect is `Unreachable`; anything else is `Failed`.

#### What a runner's container carries

| Label                        | Value                                                           |
| ---------------------------- | --------------------------------------------------------------- |
| `git-runner-swarm.managed`   | `true`: what marks a container as a runner of the panel's       |
| `git-runner-swarm.id`        | the runner's id                                                 |
| `git-runner-swarm.forge`     | `github`                                                        |
| `git-runner-swarm.url`       | the URL it serves, as normalized: `https://github.com/owner/repository` |
| `git-runner-swarm.name`      | its name                                                        |
| `git-runner-swarm.labels`    | its extra labels, comma-separated                               |
| `git-runner-swarm.lifecycle` | `persistent` or `ephemeral`                                     |
| `git-runner-swarm.cpus`      | its CPU limit, `1.5`; missing for none (since 0.2)              |
| `git-runner-swarm.memory`    | its memory limit, `4g`; missing for none (since 0.2)            |
| `git-runner-swarm.engine`    | `host` when its jobs are given the host's Docker, `own` for one of its own; missing for none (since 0.2) |
| `git-runner-swarm.gpu`       | `host` when its jobs are given the GPUs; missing if not (since 0.3) |
| `git-runner-swarm.replace`   | `after-each-job` when it is replaced once its job is done; missing if not (since 0.4) |

Labels are fixed when a container is created, so a runner's definition
never changes after creation: to change one, delete the runner and
create it again. Labels added since the first release are optional, so
a container an earlier panel made is still read, as the runner it was.

A runner's limits are applied as Docker's own: the CPU limit as the
container's `NanoCpus`, the memory limit as its `Memory`.

A runner given the host's engine has the engine's socket bound into its
container at `/var/run/docker.sock` (`Binds`), and joins the group
owning it (`GroupAdd`). The runtime is told both as an `EngineSocket`:
the socket's path on the host (`GRS_RUNNER_DOCKER_SOCKET`), which the
engine resolves, and the group, which `swarm-server` reads from the
socket the panel itself reaches Docker at.

A runner given the GPUs has the devices of `GpuDevices`
(`GRS_RUNNER_GPUS`) mapped into its container at the paths they have on
the host (`Devices`), NVIDIA's asked for as `--gpus all` asks
(`DeviceRequests`), and joins the groups owning the devices
(`GroupAdd`). Those groups are the host's, which the panel, in its own
container, cannot see; Docker gives a container the host's device files
with their owners. So before creating the runner, the runtime creates a
**probe**, `git-runner-swarm-gpu-probe-<id>`: a container of the
runner's own image, given the same devices, offline, whose `find … -exec
stat -c %g` lists the devices' groups. It is removed whatever it found;
its failing (a device the host lacks) fails the launch, before the
runner's container is made.

#### The Docker of a runner's own

A runner given an engine of its own (`git-runner-swarm.engine=own`) is
more in Docker than its container: a second container beside it, where
the engine runs, and the volumes the two share.

```
 ┌─ git-runner-swarm-<id> ─────────┐      ┌─ git-runner-swarm-<id>-docker ───┐
 │ the runner, as its image's user │      │ dockerd, privileged              │
 │                                 │      │  └ the containers of the jobs    │
 │ /var/run/docker.sock ───────────┼──────┼─ /var/run          (volume)      │
 │ /home/runner/_work ─────────────┼──────┼─ /home/runner/_work (volume)     │
 │                                 │      │  /home/runner/externals (volume, │
 │ network: its engine's ──────────┼─────▶│   a copy of the image's)         │
 └─────────────────────────────────┘      └──────────────────────────────────┘
```

- **The engine's container**, `git-runner-swarm-<id>-docker`: a
  privileged container of Docker's image of its engine
  (`GRS_DIND_IMAGE`, `docker:29-dind` unless set), run as `dockerd
  --host=unix://<socket> --group=<group>`, with the restart policy and
  the limits of its runner. The containers the runner's jobs start are
  this engine's, so the limits hold them, taken together, as they hold
  the runner's own container: the pair may use twice what the runner is
  limited to.
- **Volumes**, named `git-runner-swarm-<id>-<path>`, each mounted at the
  same path wherever it is: the directory of the engine's socket and
  the `shared` directories, in both containers; the `copied`
  directories, in the engine's alone. The engine's own store
  (`/var/lib/docker`) is an anonymous volume of its container.
- **The runner's container**, as any runner's, but in its engine's
  network (`NetworkMode: container:<engine>`), so that a port a job's
  container publishes is on the runner's `localhost`; with the volumes
  above; and with the socket's group among its user's (`GroupAdd`). It
  has no privilege of its own.

What the two share, and where, is the runner image's to say (the
`OwnEngine` of its `LaunchSpec`); for GitHub's image it is in
[its adapter](#swarm-github-githubs-official-runner-image).

Before either container, a third prepares the volumes:
`git-runner-swarm-<id>-docker-setup`, of the runner's own image, as
root, offline. Creating it has Docker fill each empty volume with what
that image has at its path, which is how the engine gets its copies,
owners and all; running it gives the shared directories to the
runner's user (`chown`), whom a new volume does not belong to. It is
removed at once.

The engine's container, the one that prepares its volumes, and the
volumes carry one label, `git-runner-swarm.engine-of=<id>`, and not
`git-runner-swarm.managed`: they are found again by it when the runner
is removed, and are no runners.

The pair lives and dies together:

- **launching** creates the volumes, prepares them, creates both
  containers, then starts the engine and, after it, the runner. A
  failure at any step removes whatever the steps before it made;
- **starting** starts the engine, then the runner; **stopping** stops
  the runner, then the engine, each given `GRS_STOP_TIMEOUT`. That is
  also what stops a runner that could not register;
- **removing** removes the runner's container, the engine's, and the
  volumes. Asked again after it failed half-way, it removes what is
  left;
- **when Docker restarts**, with the host or alone, it starts the
  engine before its runner, which joins the engine's new network.
  Docker 29 was seen to, every time it was tried; it is not something
  Docker promises;
- **when the engine's container restarts alone**, by its restart policy
  once the engine failed or by hand, the network its runner joined is
  gone, and the runner runs on in what is left of it, cut off. Docker
  restarts nothing for that. So every list of runners looks for one
  started before the engine it is in the network of, and restarts it;
  as with a runner that could not register, a runner is mended when
  something lists the runners, and no sooner;
- **when the runner exits** while its engine is down, Docker does not
  start it again, restart policy or not: it stays as it exited, until
  it is started from the panel, engine first;
- **when the runner exits for good**, as a One job runner does, its
  engine runs on until the runner is deleted.

A privileged container is no boundary: see
[security.md](security.md#what-runners-can-do) for what a Docker of its
own keeps a job from, and what it does not.

### `swarm-github`: GitHub's official runner image

`GitHubOfficialImage` turns a runner's definition into a launch spec for
`ghcr.io/actions/actions-runner`. That image is built for Actions Runner
Controller and has no entrypoint that registers a runner, so the adapter
gives its containers a short bash script as their command:

1. If the container has never registered (no `.runner` file), it runs
   `config.sh --unattended --replace --work _work --url … --token …
   --name …`, plus `--labels` and `--ephemeral` when they apply. If
   that fails, it exits with 78, whatever `config.sh` exited with: the
   runner could not register. Asked to stop meanwhile, it waits for
   what registering comes to, so its exit code says even then whether
   the runner registered.
2. It unsets `RUNNER_TOKEN`, so the jobs the runner runs (which inherit
   its environment) do not see it.
3. It `exec`s `run.sh`, so the runner is the process `docker stop`
   signals, and goes offline cleanly.

Registering only on the first start matters: the token expires an hour
after GitHub shows it, and a container started again later finds its
registration in its own filesystem and does not need it. `--replace`
lets a runner recreated under a name GitHub still lists (offline) take
that name over.

| Variable           | Value                                                    |
| ------------------ | -------------------------------------------------------- |
| `RUNNER_URL`       | the scope's URL                                          |
| `RUNNER_NAME`      | the runner's name                                        |
| `RUNNER_LABELS`    | its extra labels, comma-separated                        |
| `RUNNER_EPHEMERAL` | `true` or `false`                                        |
| `RUNNER_TOKEN`     | the registration token (a secret variable)               |
| `RUNNER_WAIT_FOR_DOCKER_IN_SECONDS` | `120`, for a runner given an engine of its own only: the image's `run.sh` then waits for `docker ps` to answer before it starts the runner |

Restart policy: `unless-stopped` for a persistent runner, so it comes
back after a crash or a reboot; none for an ephemeral one, which is done
once it exits.

What a runner of the image and an engine of its own share
(`OwnEngine`):

| What                 | Value                    | Why                                                                                           |
| -------------------- | ------------------------ | --------------------------------------------------------------------------------------------- |
| shared directory     | `/home/runner/_work`     | Where `--work _work` puts everything a job works on. Jobs mount it into the containers they start, and the runner mounts it into a `container:` job, by its path. |
| copied directory     | `/home/runner/externals` | The Node the runner mounts into a job's containers to run JavaScript actions. A copy, and not the runner's own: a runner that updates itself moves its `externals` aside for the new ones, which it cannot do to a directory it shares. |
| socket               | `/var/run/docker.sock`   | Where the image's Docker CLI looks, and what the runner mounts into a job's containers.        |
| group                | `123`                    | The image's `docker` group, which its user is in.                                             |
| user                 | `1001`                   | The image's `runner` user, who has to own the work directory.                                 |

That is how Actions Runner Controller lays out a runner and its
Docker-in-Docker container, which the image is built for.

The adapter also reads what the runner says it is doing (`activity.rs`),
the one place in the backend that knows the runner's words. GitHub's
runner writes, each after the time:

```
2026-11-10 07:07:20Z: Listening for Jobs
2026-11-10 07:09:02Z: Running job: build
2026-11-10 07:11:47Z: Job build completed with result: Succeeded
```

The last line that tells decides: after `Running job: build`, the
runner is running `build`, whatever the name holds (spaces, colons, a
matrix's parentheses; one longer than a `JobName` is cut short); after
either of the others, it runs none. Three more lines end a job, as a
runner killed while it cancels one never says the job is done:
`Exiting...`, which the runner writes when told to stop, and `Exiting
runner...` and `Restarting runner...`, which the image's `run.sh`
writes when the runner is ending, or has. Without them, a runner
stopped at a job and started again would be said to run it until it
listens again. One killed outright says none of them, and, started
again, is said to run its job for the few seconds until it listens.

That is all a runner writes, and little: 61 lines in six hours and 29
jobs, in one real runner's log. But GitHub's image tells its runners to
print their **diagnostic log** to their output as well
(`ACTIONS_RUNNER_PRINT_LOG_TO_STDOUT=1`, for the controller the image
was made for), and that log is 298,000 lines over the same six hours,
4000 to 15,000 to a job, written by the listener (`[RUNNER <time>
<level> <what>] …`) and by the worker, the program that runs one job
(`[WORKER <time> …`). The line naming a job is hundreds of lines behind
within a second of it, and out of any reach long before the job ends.

So a worker's line is read too: it tells that a job is being run, as
the worker is there for nothing else. The line that named the job is
looked for before it in the lines read; found, it names the job;
otherwise the runner is running a job without a name, which is how the
panel shows it, and how it shows most of a job of GitHub's image after
its first moments. The listener's lines tell nothing either way, and
are passed over.

The panel leaves the image's setting as it is. Starting runners with
`ACTIONS_RUNNER_PRINT_LOG_TO_STDOUT=0` would keep the log to the
runner's `_diag` directory and name every job for as long as it runs,
but would change what every runner's logs show from what GitHub's
image makes them.

The words are runner 2.338's, read in the image's own files and in what
real runners logged, and no contract of the runner's. A line counts
only when written just so (the runner's own with or without the time
before it); every other line is passed over, whichever output it was
written to. Should the runner change its words, its runners are listed
as running no job, not as running a wrong one.

#### An account on GitHub

`GitHubTokenAccount` is the `ForgeAccount` for GitHub, held as a
personal access token and asked through GitHub's REST API:

| Asked                    | Request                                                                                   |
| ------------------------ | ----------------------------------------------------------------------------------------- |
| a registration token     | `POST /repos/{owner}/{repo}/actions/runners/registration-token`, or `/orgs/{org}/…`        |
| the runners of a scope   | `GET /repos/{owner}/{repo}/actions/runners?per_page=100&page=N`, or `/orgs/{org}/…`, page after page |
| to forget a runner       | the list, for the id GitHub gives the runner of that name, then `DELETE …/actions/runners/{id}` |

A scope with a repository is the repository's; one without is an
organization's, GitHub having no runners for a personal account.

The token goes in each request's `Authorization` header, to the API's
address (`GRS_GITHUB_API`) and nowhere else: no redirect is followed.
Each request is given ten seconds. What GitHub answers is turned into
a `ForgeError` in the user's terms: `401` is a token GitHub does not
know; `403`, one it does not let through, with the permission that
takes for a repository's runners or an organization's; `404`, a scope
GitHub does not know or show the token; a redirect, a scope that
moved; a spent rate limit and anything else, a failure.

The client is `hyper`'s, which the Docker client and the server
already bring, over `rustls` with the system's root certificates
(`SSL_CERT_FILE`, when set) and `aws-lc-rs`, the cryptography `rustls`
defaults to. So there is no OpenSSL to install or link; `aws-lc` is C
and assembly, which Cargo builds with the target's C compiler.

### `swarm-memory`: runners kept in memory

A `RunnerRuntime` that keeps runners in a map and runs nothing: to try
the panel without Docker (`GRS_RUNTIME=memory`), and to test the API
without an engine. It has an image once the image is pulled, which is
at once. Its runners log nothing; the log of one followed while it runs
ends, as an engine's would, when it is stopped or removed.

### `swarm-http`: the API and the web panel

An `axum` router: the API under `/api` (see [api.md](api.md)) and, given
the web panel's directory, its files at every other path. Paths that are
not files get `index.html`, so the panel loads at any URL. Requests and
responses are DTOs of their own (`dto.rs`), translated into value
objects at the edge. Unknown fields in a body or a query are refused, and
`ApiError` maps each failure to a status and a body naming the field at
fault (see [api.md](api.md#errors)). A pull that is asked for is run in
a task of its own, and its request answered as it begins: the pull ends
whether or not anyone is left to hear of it.

A runner's log is also answered as it is logged, as server-sent events,
and whole, as a file sent as it is read (`log_streams.rs`). The events
go on for as long as the runner runs, so they end, too, when the server
is asked to stop: the router is given a `Shutdown` as an extension,
which the server asks for on SIGTERM, or a panel with a log open would
never finish what it serves, and never exit.

Before any of it, a request is checked for the names it carries
(`hosts.rs`): it is answered only when sent to a name the panel is
served as (its `Host`), from no page or from a page of the panel's own
(its `Origin`). That is what keeps a page of another site, open in the
browser of someone who can reach the panel, from using the panel
through a name of its own (see
[security.md](security.md#the-names-the-panel-answers-to)).

After that, when the panel is given a password, a request of the API
is checked for whether it shows the password is known (`login.rs`).
Every path under `/api` but `GET /api/health` and `/api/session` is
answered only to a request carrying the cookie of a session, opened by
logging in at `/api/session`, or the password itself as a bearer token;
any other is answered `401`. The check is on the path's prefix, not on
a list of endpoints, so an endpoint added to the API is guarded without
knowing of it. The web panel's files are not guarded, the login form
being among them.

- **The password** is a `Password`, which `swarm-server` reads from
  `GRS_PASSWORD`: at least 8 characters, with a `Debug` that shows no
  value and nothing that hands it out. It is compared with a guess byte
  by byte without stopping at the first that differs.
- **Sessions** are a map in memory, from a token (two random UUIDs) to
  when the session ends: a week after it was last used. There are a
  hundred at most, the one used longest ago making room for a new one,
  and none after a restart.
- **The cookie** is `HttpOnly`, `SameSite=Strict`, and `Secure` when a
  proxy says the request came over HTTPS; it is named for the port the
  panel is reached on, and sent again once a day while its session is
  used.
- **Guesses** are counted across every request: after ten wrong
  passwords within a minute, none is looked at until the oldest is a
  minute old (`429`).

What it protects, and what it leaves to a tunnel or a proxy, is in
[security.md](security.md#the-password).

### `swarm-server`: the composition root

The binary, `git-runner-swarm`. The only code that knows every adapter.
It reads the configuration from the environment (`config.rs`, see
[configuration.md](configuration.md)), builds the runtime and the
images, hands them to a `RunnerService`, with an account on GitHub if
it is given a token, and serves the router. Logs go
to stderr, in colour only on a terminal. On SIGTERM or Ctrl-C it
finishes the requests under way, ends the logs followed, and exits;
runners are left running.

Beside the router, one task runs for as long as the server serves: it
calls `RunnerService::reconcile` every ten seconds, which is what
replaces finished runners and stops those that cannot register with no
one looking at the panel. It runs with or without an account. Asked to
stop, the server lets a pass under way finish, for five seconds at
most, so a runner is not left half replaced; if it is, the next start
sets it right.

Run as `git-runner-swarm healthcheck`, it serves nothing: it asks the
panel serving on the configured address for `GET /api/health`, and
exits 0 if that answers `200`, 1 with the reason if not.

## How a runner is created

When Docker lacks the runner's image, the web panel first has it pulled,
on its own (`POST /api/images/{key}/pull`), and shows how far along the
pull is by asking for the images every second; it goes on to the steps
below once the image is there. A script may leave that out: step 6
pulls what is missing.

1. The web panel posts the form to `POST /api/runners`.
2. `swarm-http` turns the body into a `CreateRunner` command, building
   each value object. An invalid value is answered `422`, naming the
   field.
3. `RunnerService::create` picks the image (the one asked for, or the
   forge's default) and makes a `RunnerDefinition` with a new id.
4. It lists the existing runners, and refuses the new one (`409`) if
   another has the same name in the same scope, ignoring case. From
   here to the runner's launch, no other runner is created.
5. Given no token, it asks the account on the runner's forge for one;
   with no account there, the runner was refused at step 3 (`422`). The
   image adapter turns the definition and the token into a
   `LaunchSpec`.
6. Once any pull of the image under way has ended, the runtime pulls
   the image if Docker lacks it, finds the groups of the GPUs' devices
   if the runner is given them, makes the engine of the runner's own if
   it is given one (its image pulled if missing, the volumes the two
   share, its container), creates the container with the spec and the
   definition's labels, and starts it, its engine first.
7. The container's script registers the runner with GitHub and runs it.
   The API answers `201` with the runner as Docker now reports it.

From then on the panel only reads containers. Every list of runners
asks Docker afresh, reads the end of each running runner's log for the
job it is running, and, with an account on GitHub, is answered with
what GitHub says of each runner.

## The web panel

`web/` is a Vue 3 application in TypeScript, built by Vite, and laid out
the same way as the backend:

```
web/src/
  core/runner.ts            the API's types, and what the panel makes of a runner:
                            its health, its status in words, whether it is running a job,
                            grouping by owner, filters as a query
  core/gateway.ts           the port: RunnersGateway, and GatewayError (message, status, field)
  adapters/httpGateway.ts   the port over the HTTP API
  state/useRunners.ts       the panel's state: runners, filters, images, busy runners, notices,
                            and whether the panel has an account on GitHub
  components/               the page's parts (below)
  testing/fakeGateway.ts    an in-memory gateway for tests
  styles/                   tokens.css (colours, type, spacing) and base.css
  App.vue, main.ts          the page, and the one place the HTTP gateway is chosen
  core/session.ts           what the API says of the session, and a gateway watched for its ending
  state/useSession.ts       whether the panel asks for a password, and this browser is logged in
  Entrance.vue              what main.ts mounts: the login form when one is due, App otherwise
```

- **State.** `useRunners` polls the API every five seconds. When
  filters are set, it fetches every runner (for the summary and the
  filters' options) and the matching ones (for the racks). A generation
  counter drops answers that arrive after the filters changed. Actions
  mark their runner busy until they finish; a failure becomes a notice.
  The images are asked for once, again each time the form is opened,
  and every second while one of them is being pulled, never otherwise.
- **Logs.** `useRunnerLogs` follows an open runner's log through the
  gateway, which the HTTP gateway does with the browser's `EventSource`
  (the one thing besides `fetch` only the gateway uses). Lines that
  come together are gathered for a tenth of a second, and drawn once;
  the page keeps the last 5,000. A dropped connection the browser makes
  again, picking up where it was; once the runner stops, the log is
  followed again, from where it got to, when the runner is listed
  running. If the log cannot be followed at all, behind a proxy that
  holds it back, say, it is read every few seconds instead.
- **Components.** `SwarmStrip` (every runner's lamp and the counts),
  `FilterBar`, `OwnerRack` (one owner's runners), `RunnerRow` (one
  runner, with its actions and, in the row itself, the question asked
  before it is deleted, or stopped in the middle of a job),
  `StatusLamp`, `CreateRunnerPanel` (the form, as a dialog that
  marks the field the API blames, and has the image pulled first when
  Docker lacks it), and `RunnerLogs` (a runner's log as
  it is written, with each line's time and a download of the whole).
- **Busy runners.** Whether a runner is running a job is decided in
  one function, `isBusy` (`core/runner.ts`), and everything that needs
  to know asks it: the status in words (*Running job build*), the
  question before a runner is stopped or deleted, the summary's count.
  It is not the state's `busy`, which holds the runners something is
  being done to.
- **Design.** Colour means status and nothing else: the lamps are the
  only saturated things on the page, so a runner in trouble is the first
  thing seen. Everything else is steel and ink, in tokens
  (`styles/tokens.css`) defined twice, for light and for dark, chosen by
  the system's `prefers-color-scheme`. Fonts (Atkinson Hyperlegible Next
  and Mono) are bundled, so the panel loads nothing from elsewhere.
- **Accessibility.** Every field has a label; the status is always in
  words beside its lamp, which is hidden from screen readers; the form
  moves focus to the first field, closes on Escape and hands focus back;
  changes are announced, a pull by the quarter rather than at every
  step of its bar; animations stop under reduced motion.
- **Logging in.** `Entrance` asks the API about the session before
  anything else, and shows `LoginForm` in the panel's place when a
  password is asked for and this browser is not logged in. The session
  is a cookie the server sets and the browser keeps: no code of the
  panel's sees it. `App` is given its gateway through
  `noticingSessionEnd`, which tells the session's state of any call the
  API refuses with `401`. That is how a session ended by a restart
  brings the form back within a poll, and why neither the panel's
  state, nor a call added to the gateway, knows anything of sessions.

## The image

The `Dockerfile` has three stages: Node builds the web panel, Rust
builds the server (with Cargo's registry and target directory as build
caches), and both land in `gcr.io/distroless/cc-debian13`, which holds
the C runtime the binary needs and nothing else: no shell, no package
manager. The image is about 60 MB, a tenth of it the TLS the panel
speaks to GitHub's API. With nothing in it to check the panel
with, its `HEALTHCHECK` is the panel's own binary, run as
`git-runner-swarm healthcheck`.

It is built for linux/amd64 and linux/arm64. The two build stages run on
the platform doing the build, whichever the image is for: the web panel
is the same files on every platform, and the server is cross-compiled
for the image's (`--target`, with a cross C compiler, which links it
and builds the one dependency that is not Rust alone: `aws-lc`, the
cryptography under the TLS spoken to GitHub's API). Only the last stage, which runs nothing, is of the image's platform,
so building for arm64 on amd64 emulates nothing and takes as long as
building for amd64. Releases are published to Docker Hub by the
`release` workflow (see [development.md](development.md#releasing)). It runs as root, because reaching the
Docker socket requires it, and the socket is root on the host either
way (see [security.md](security.md)).

## Decisions, and what they cost

- **Docker as the only store.** Nothing to back up or migrate, and the
  panel can never disagree with Docker about which runners exist. The
  cost is that a runner's definition is fixed at creation, and the
  panel only knows what labels can hold.
- **Pulls in memory.** How a pull is doing is nowhere in Docker, so the
  panel keeps it, for as long as it runs. A panel restarted while it
  pulls has forgotten the pull, which ended with it, and has to be
  asked for it again.
- **No forge credentials, unless given.** Left as it comes, the panel
  holds no credential of GitHub's: it is given a registration token per
  runner, which expires within the hour and registers runners and
  nothing else. So it cannot remove a runner's registration when the
  runner is deleted, nor fetch tokens itself: GitHub drops offline
  runners on its own (a day for an ephemeral one, two weeks for
  another), or they are removed by hand. That stays the default,
  because the alternative is not small. Given a personal access token
  (`GRS_GITHUB_TOKEN`), the panel fetches tokens, removes
  registrations, shows GitHub's view and replaces runners after each
  job; and it then holds a secret that lasts, that GitHub cannot limit
  to runners alone (a repository's takes its **Administration**), that
  anyone who reaches a panel without a login can use through it, and
  that `docker inspect` shows on the host. It also makes the panel
  depend on GitHub's API and its rate limit, which is why what GitHub
  says is remembered for a while, and why nothing fails when GitHub
  does: a runner is still listed, and still deleted. A personal access
  token was chosen over a GitHub App for being one setting to give; an
  App, narrower and not tied to a person, would be another adapter of
  the same port.
- **A runner's job is read in its log.** It needs no credential and
  nothing of GitHub, and shows a job within seconds of the runner taking
  it. The costs: a question to Docker for each running runner on every
  list; words that are the runner's to change, in which case runners
  are listed as running no job until the adapter learns the new ones; a
  job that cannot be told when it cannot be read, which the panel shows
  as it shows a runner at rest; and, with GitHub's image, a job named
  only in its first moments, as its runners print their diagnostic log
  where the line that named it is soon lost.
- **A script for the official image.** GitHub's image is the one GitHub
  maintains and updates; giving it a command keeps it unmodified, rather
  than shipping and maintaining an image of the panel's own.
- **A whole engine for a runner's Docker.** A container beside the
  runner, running Docker in Docker, is what gives jobs an engine that
  holds their files at their paths, and nothing of the host's. It costs
  a privileged container and an image store for each such runner, and
  it is no sandbox: an engine cannot run without the host's privileges.
  Sharing the host's engine costs none of that, and gives jobs the
  host; the choice is left to whoever creates the runner.
- **One password, kept nowhere.** The login is a password from the
  panel's environment and sessions in its memory: no users, no store,
  nothing to migrate, as with everything else the panel knows. The cost
  is that everyone shares it, a restart logs everyone out, and it does
  not stand in for TLS: the panel is still meant for localhost, or
  behind a tunnel or a proxy; see [security.md](security.md).
