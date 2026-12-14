# Extending

The panel is built so that what varies is an adapter: another runner
image, another forge, another engine or another way of holding an
account on a forge is added beside what is there, without changing the
use cases. How the pieces fit is in
[architecture.md](architecture.md).

## Another runner image

An image runners can be created from is an adapter of the
`RunnerImage` port: it says which image it runs, which forge it serves,
how to start a container of that image so the runner in it registers,
and how to tell from what the runner logs which job it is running.
Nothing else in the backend knows anything about images.

1. **A crate** beside `swarm-github`, or a module in it for another
   GitHub image, depending only on `swarm-application` and
   `swarm-domain`. A sketch:

   ```rust
   use swarm_application::ports::{
       EnvironmentVariable, LaunchSpec, OwnEngine, RestartPolicy, RunnerActivity, RunnerImage,
   };
   use swarm_domain::{
       Forge, ImageReference, LogLine, RegistrationToken, RunnerDefinition, RunnerLifecycle,
   };

   /// A runner image of our own, with the tools our jobs need.
   #[derive(Debug, Clone)]
   pub struct ToolboxImage {
       image: ImageReference,
   }

   impl RunnerImage for ToolboxImage {
       fn key(&self) -> &str {
           "toolbox" // what the API and the form choose it by
       }

       fn description(&self) -> &str {
           "Our runner image: GitHub's, with compilers and Docker's CLI"
       }

       fn forge(&self) -> Forge {
           Forge::GitHub
       }

       fn image(&self) -> &ImageReference {
           &self.image
       }

       fn launch_spec(&self, runner: &RunnerDefinition, token: &RegistrationToken) -> LaunchSpec {
           LaunchSpec {
               image: self.image.clone(),
               command: vec!["/usr/local/bin/start-runner".to_owned()],
               environment: vec![
                   EnvironmentVariable::plain("RUNNER_URL", runner.scope().to_string()),
                   EnvironmentVariable::plain("RUNNER_NAME", runner.name().as_str()),
                   EnvironmentVariable::plain("RUNNER_LABELS", runner.labels().to_comma_separated()),
                   // A secret: its value never shows in Debug output or logs.
                   EnvironmentVariable::secret("RUNNER_TOKEN", token.expose()),
               ],
               restart: match runner.lifecycle() {
                   RunnerLifecycle::Persistent => RestartPolicy::UnlessStopped,
                   RunnerLifecycle::Ephemeral => RestartPolicy::Never,
               },
               // What a runner of the image shares with a Docker of its
               // own; `None` if its runners cannot be given one.
               own_engine: Some(OwnEngine {
                   shared: vec!["/home/runner/_work".to_owned()],
                   copied: vec!["/home/runner/externals".to_owned()],
                   socket: "/var/run/docker.sock".to_owned(),
                   group: 123,
                   user: 1001,
               }),
           }
       }

       fn activity(&self, _log: &[LogLine]) -> RunnerActivity {
           // This adapter does not read what its runner logs: its runners
           // are never shown at a job, and are stopped without a question.
           RunnerActivity::Untold
       }
   }
   ```

   The command must register the runner only on the container's first
   start (the token expires within the hour), keep the token from the
   jobs, leave the runner as the process `docker stop` signals, and
   exit with 78 (`Runner::UNREGISTERED_EXIT_CODE`) when the runner
   cannot register, and for nothing else: the panel stops a runner
   that exits with it, rather than have it restarted for ever.
   The `SCRIPT` in `swarm-github/src/official.rs` does all four for
   GitHub's image; an image laid out like GitHub's is best adapted in
   that crate, where it can reuse the script.

   `activity` says what the runner is doing, given the latest lines its
   container logged, oldest first. It is called for every running
   runner each time runners are listed, with the log's last 200 lines
   first, so it should do no more than look through them, from the
   last. It answers:

   - `RunnerActivity::Running(Some(job))` when the last thing the
     lines tell is that the runner took this job. The name is a
     `JobName`: one line, 1 to 255 characters, so cut what the runner
     wrote to fit.
   - `RunnerActivity::Running(None)` when the lines show the runner at
     work on a job, and none of them names it. Say so rather than
     `FurtherBack`: that a job is running is what is asked before the
     runner is stopped, and the panel does not read on for a name.
   - `RunnerActivity::Idle` when the last thing they tell is that the
     runner runs none: it finished its job, waits for one, or was
     stopped or started since.
   - `RunnerActivity::FurtherBack` when they do not tell. The panel
     then reads further back, 1000 lines and then 5000, and asks again;
     so answer it only when more of the log could tell.
   - `RunnerActivity::Untold` when the adapter cannot tell at all: its
     runner does not log what it does, or not in a way the adapter
     knows. That is a fair answer, and the sketch's. The runners are
     then shown as *Running*, never as running a job, and **Stop** stops
     them without asking; nothing else depends on it.

   Count a line only when it is written just as the runner writes it,
   and pass over every other, whichever output it went to: what a
   runner writes is not a promise, and a job not told is better than a
   job told wrong. Look at what a real runner of the image logs before
   trusting what it is said to: GitHub's image has its runners print
   their diagnostic log, thousands of lines to a job, which its adapter
   reads around.
   An image that runs GitHub's own runner is, again, best adapted in
   `swarm-github`, where `activity::read` already reads it.

   `own_engine` is what the image's runners share with a Docker of
   their own, when they are given one: the containers their jobs start
   are run by an engine beside the runner, which has to find the
   runner's files at the runner's paths. An image says:

   - `shared`: the directories both hold, the same files at the same
     path. Everything a job may mount into a container, or that the
     runner mounts into one, has to be under one of them: the runner's
     work directory. Each is given to `user`, and may be missing from
     the image;
   - `copied`: directories the engine is given a copy of, as the image
     has them, while the runner keeps its own: what the runner hands
     its jobs' containers, but must stay free to replace;
   - `socket`: where the image's Docker CLI looks for an engine. The
     directory it is in is replaced, in the runner's container, by one
     the engine writes its socket to: nothing else of the image's
     should be needed from it;
   - `group` and `user`: the group the socket is for, which the runner's
     user is made a member of, and the id of that user.

   The engine starts with the runner and takes a few seconds to listen:
   an image's command should wait for it, as GitHub's `run.sh` does
   when `RUNNER_WAIT_FOR_DOCKER_IN_SECONDS` is set. An image whose
   runners cannot use a Docker of their own says `None`, and creating
   one of them with one fails, saying so.

2. **The workspace**: the crate is a member already (`crates/*`); add it
   to `[workspace.dependencies]` in `backend/Cargo.toml`, and as a
   dependency of `swarm-server`.

3. **The composition root**: add it to `images()` in
   `swarm-server/src/main.rs`. The first image of each forge is that
   forge's default:

   ```rust
   fn images(config: &Config) -> RunnerImages {
       RunnerImages::new([
           Arc::new(GitHubOfficialImage::new(config.github_image.clone())) as Arc<dyn RunnerImage>,
           Arc::new(ToolboxImage::new(config.toolbox_image.clone())),
       ])
   }
   ```

   If its image should be configurable, read a `GRS_*` variable for it in
   `config.rs`, as `GRS_GITHUB_IMAGE` is read.

4. **Tests**: unit tests of `launch_spec` (the command, each variable,
   the token as a secret, the restart policy per lifecycle, what its
   runners share with an engine of their own), and, if it runs a
   script, a test running the script with stand-ins for the runner's
   own programs, as `swarm-github/tests/registration_script.rs` does.
   If it reads its runner's log, unit tests of `activity` over
   logs as the runner writes them, as `swarm-github/src/activity.rs`
   has: a runner that never took a job, one running a job, one done
   with it, one running the next, one stopped or started again in the
   middle of one, one at a job named out of sight, names with spaces
   and punctuation, an empty log, and lines that tell nothing.

The web panel needs no change: with more than one image, the form offers
a choice between them, by their descriptions, and pulls or updates the
one chosen.

## Another forge: Gitea, Forgejo

A forge is a variant of `Forge`, plus at least one image that serves it.

1. **The domain**: add the variant to `Forge` (`swarm-domain/src/forge.rs`),
   its name to `as_str` (`gitea`, `forgejo`), and the variant to
   `Forge::ALL`. The compiler then points at every `match` that must
   handle it.

2. **An image adapter** for the forge's runner, as above, with its own
   registration. Gitea's and Forgejo's runner registers with
   `register --no-interactive --instance <URL> --token <token> --name
   <name> --labels <labels>` and then runs as a daemon; its
   registration is kept in a `.runner` file, so the same first-start
   rule applies. What it logs when it takes a task and when the task is
   done is its own, for its adapter's `activity` to read; until it
   does, `RunnerActivity::Untold` is the answer.

3. **Scopes**: `RunnerScope` holds an owner, or an owner and a
   repository, at a forge's address. That fits runners of a repository,
   a user or an organization. Gitea also has runners for a whole
   instance, which would be a third kind of scope.

4. **The web panel**: the form should send the `forge` of the image it
   chooses (the API answers each image's `forge`, and refuses an image
   of another forge than the one asked for), and its hints should name
   where each forge shows a registration token. Racks already name the
   forge's host when it is not `github.com`.

5. **An account on the forge**, if the panel is to ask it for tokens
   itself: an adapter of `ForgeAccount`, as below. A forge works
   without one, each runner created from a token a person brings.

6. **The README and these docs**: say the forge is supported, and how to
   get its tokens.

## Another account on a forge

What the panel asks a forge itself is an adapter of the `ForgeAccount`
port: a registration token for a scope, the runners the forge lists
there, and to forget one by its name. `GitHubTokenAccount`, in
`swarm-github`, is the one there is: GitHub's REST API, asked with a
personal access token.

A **GitHub App** would be another, beside it in `swarm-github`: the
same three requests, each sent with an installation's token rather than
a person's, which the adapter gets from GitHub with a JWT signed by the
App's key, and renews when it expires. Nothing else changes: the use
cases know an account, not how it is held. Another forge's account
(Gitea's, with one of its access tokens) is an adapter in that forge's
crate.

An account's adapter must:

- **say which forge it is on, and where** (`forge`, `address`): it is
  asked only about runners whose URL starts with that address;
- **keep its credential to itself**: sent to the forge's API and nowhere
  else (no redirect followed), in no `Debug` output, no log and no
  error;
- **tell failures apart** with `ForgeError`: the credential refused,
  saying what it must be allowed (`Refused`); a scope the forge does not
  know or show it (`ScopeNotFound`); the forge out of reach
  (`Unreachable`); anything else (`Failed`). The messages are shown to
  the person at the panel, in the form or in the log;
- **list every runner of a scope**, however many pages that takes, each
  with the name the forge lists it under: the panel finds its own by
  name, ignoring case;
- **take a runner the forge does not list for removed**: forgetting one
  already forgotten is no error;
- **not wait for ever**: the panel's lists wait on it when what the
  forge said has grown old.

Then read its credential in `swarm-server/src/config.rs`, as
`GRS_GITHUB_TOKEN` is read, into a type whose `Debug` shows nothing,
and give the service the account in `account()` in `main.rs`
(`RunnerService::with_account`; the first given for a forge at an
address is the one used). Its tests should mirror
`swarm-github/tests/account.rs`: each request against a stand-in for
the forge's API, checking where it goes and with what, and each answer
the forge can give.

## Another engine

Where runners run is an adapter of the `RunnerRuntime` port:
`swarm-docker` for a Docker engine, `swarm-memory` for none.

An engine's adapter must:

- **keep each runner's definition with the runner itself**, as
  `swarm-docker` keeps it in container labels, so the engine stays the
  only store and runners outlive the panel;
- **list only the panel's runners**, never other workloads;
- **map the engine's states to `RunnerStatus`**, keeping the exit code
  of a runner that exited or is being restarted;
- **apply the launch spec** as it is given (command, environment,
  restart policy) and never show a secret variable's value;
- **treat starting a running runner, and stopping a stopped one, as
  done**, and an unknown runner as `RuntimeError::NotFound`;
- **leave a runner stopped while it is being restarted as it last
  exited**, with that exit code and not to be restarted: it is how a
  runner that could not register is taken out of its restarts;
- **say whether the engine answers** (`ping`), which is what the
  panel's health is;
- **read the end of a runner's log cheaply** (`logs`): besides showing
  a runner's logs, the panel reads the last 200 lines of every running
  runner's each time it lists them, at once, to tell the jobs they run;
- **give a runner that asks for it an engine of its own**
  (`EngineAccess::Own`), holding what the runner's `LaunchSpec` says
  the two share (`own_engine`) at the same paths, started before the
  runner, stopped after it and removed with it, and listed as no
  runner; or refuse to launch such a runner, saying it cannot;
- **say whether it has an image** (`has_image`), and **pull one when
  asked** (`pull_image`) whether or not it has it, which is how an
  image is updated. As it pulls, it tells the callback it is given how
  far along the pull is, a `PullProgress`: in hundredths, never less
  than it last said, and not at all for as long as the engine cannot
  say. A pull that fails says why in the engine's own words, or its
  registry's (`RuntimeError::ImageUnavailable`): the panel shows them
  as they are. `ensure_image`, which creating a runner calls, pulls
  only an image the engine lacks;
- **read a runner's log as a stream** (`stream_logs`): its latest lines
  or every one, oldest first, leaving out those logged before a time;
  each with the time the engine logged it, if it records one, apart
  from the text; a line the engine keeps in parts put back together;
  and, followed, each line as it is logged, the stream ending when the
  runner stops, at once if it is not running. The live logs, their
  download, and a reader picking up where it got to all rest on it;
  `Unreachable` and `NotFound` as everywhere else.

Then add a value of `GRS_RUNTIME` for it in `swarm-server/src/config.rs`,
and a branch in `runtime()` in `main.rs`. Its tests should mirror
`swarm-docker/tests/docker_runtime.rs`: each port method against a real
engine, ignored unless asked for.
