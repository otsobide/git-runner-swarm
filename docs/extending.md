# Extending

The panel is built so that what varies is an adapter: another runner
image, another forge, another engine or another way of holding an
account on a forge is added beside what is there, without changing the
use cases. How the pieces fit is in
[architecture.md](architecture.md).

## Another runner image

An image runners can be created from is an adapter of the
`RunnerImage` port: it says which image it runs, which forge it serves,
and how to start a container of that image so the runner in it
registers. Nothing else in the backend knows anything about images.

1. **A crate** beside `swarm-github`, or a module in it for another
   GitHub image, depending only on `swarm-application` and
   `swarm-domain`. A sketch:

   ```rust
   use swarm_application::ports::{EnvironmentVariable, LaunchSpec, RestartPolicy, RunnerImage};
   use swarm_domain::{Forge, ImageReference, RegistrationToken, RunnerDefinition, RunnerLifecycle};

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
           }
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
   the token as a secret, the restart policy per lifecycle), and, if it
   runs a script, a test running the script with stand-ins for the
   runner's own programs, as `swarm-github/tests/registration_script.rs`
   does.

The web panel needs no change: with more than one image, the form offers
a choice between them, by their descriptions.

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
   rule applies.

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
  panel's health is.

Then add a value of `GRS_RUNTIME` for it in `swarm-server/src/config.rs`,
and a branch in `runtime()` in `main.rs`. Its tests should mirror
`swarm-docker/tests/docker_runtime.rs`: each port method against a real
engine, ignored unless asked for.
