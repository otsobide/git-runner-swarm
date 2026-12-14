# Using git-runner-swarm

Everything about running the panel and managing runners with it. For a
quick start, see the [README](../README.md); for the settings, see
[configuration.md](configuration.md).

- [Running the panel](#running-the-panel)
- [Creating a runner](#creating-a-runner)
- [Using a runner in workflows](#using-a-runner-in-workflows)
- [Reading the panel](#reading-the-panel)
- [Finding runners](#finding-runners)
- [Stopping, starting and deleting](#stopping-starting-and-deleting)
- [Runners outlive the panel](#runners-outlive-the-panel)
- [Looking inside a runner](#looking-inside-a-runner): its logs
- [Troubleshooting](#troubleshooting)
- [Removing everything](#removing-everything)

## Running the panel

The panel needs a Linux host with Docker, on amd64 or arm64. Its image
is published on Docker Hub as
[`otsobide/git-runner-swarm`](https://hub.docker.com/r/otsobide/git-runner-swarm),
tagged with each version (`0.2.1`), each minor version's latest (`0.2`)
and `latest`.

With this repository's [`compose.yaml`](../compose.yaml), in the
directory it is in:

```sh
docker compose up -d
```

Then open <http://localhost:8080>. The compose file publishes the panel
on `127.0.0.1` only, mounts the host's Docker socket, and restarts the
panel with Docker (`restart: unless-stopped`). Anyone who can reach the
panel controls the host's Docker, so read [security.md](security.md)
before making it reachable from anywhere else.

Without Compose, the same thing is:

```sh
docker run -d --name git-runner-swarm --restart unless-stopped \
  -p 127.0.0.1:8080:8080 \
  -v /var/run/docker.sock:/var/run/docker.sock \
  otsobide/git-runner-swarm
```

To run the panel built from this repository instead, build it under the
same name first: `docker build -t otsobide/git-runner-swarm .`.

To try the panel without touching Docker, run it with
`GRS_RUNTIME=memory`: runners are then kept in memory, nothing runs,
and everything is forgotten when the panel stops.

### Upgrading and stopping it

```sh
docker compose pull && docker compose up -d   # upgrade to the latest release
docker compose down                            # stop it, and keep it from starting with Docker
```

To upgrade only when you choose to, pin a version in `compose.yaml`
(`otsobide/git-runner-swarm:0.2`) and change it when you do.

Neither touches the runners: they are containers of their own, and keep
running while the panel is down. A new panel finds them again (see
[Runners outlive the panel](#runners-outlive-the-panel)).

## Creating a runner

![The form a runner is created from, beside the panel](images/new-runner.png)

Choose **New runner** and fill in the form:

**Repository or owner URL.** What the runner takes jobs from:

- a repository's URL, `https://github.com/owner/repository`, for a
  runner of that repository alone;
- an organization's URL, `https://github.com/organization`, for a
  runner of every repository of the organization (which the
  organization's settings can narrow to some repositories, with runner
  groups).

GitHub has no runners for a personal account as a whole: on a personal
account, a runner serves one repository. The URL may end in `/` or
`.git`, so a URL copied from the repository's page or from a clone
command works as it is.

**Registration token.** A one-time token GitHub issues to register a
runner with:

- for a repository: the repository's **Settings › Actions › Runners ›
  New self-hosted runner**;
- for an organization: the organization's **Settings › Actions ›
  Runners › New runner › New self-hosted runner**.

GitHub shows the token inside the `./config.sh --url … --token …` command
on that page; only the token is needed. It expires an hour after GitHub
shows it, but only the runner's first start needs it, so a runner keeps
working after its token expires. With the GitHub CLI, a token can be
had without the browser:

```sh
gh api -X POST repos/OWNER/REPOSITORY/actions/runners/registration-token --jq .token
gh api -X POST orgs/ORGANIZATION/actions/runners/registration-token --jq .token
```

**Name.** What GitHub lists the runner as: up to 64 letters, digits,
`-`, `_` and `.`. Two runners of one repository or organization cannot
share a name (ignoring case), since GitHub would let the second replace
the first: the panel refuses the second.

**Labels.** Extra labels to select the runner by in a workflow's
`runs-on`, separated by commas or spaces: `gpu, large`. Each is up to
100 letters, digits, `-`, `_` and `.`. GitHub gives every runner
`self-hosted`, its operating system (`Linux`) and its architecture
(`X64` or `ARM64`) on its own.

**Jobs.**

- **Job after job** (persistent): the runner keeps taking jobs until it
  is stopped, and Docker restarts it if it exits or the host reboots.
  What a job leaves in the container (files, installed tools) is still
  there for the next job.
- **One job** (ephemeral): the runner takes a single job and exits, so
  no job ever runs where another ran. GitHub removes the runner once its
  job is done: to take another job, create a new runner.

**Limits.** How much of the host the runner, its jobs included, may
use. Left empty, it may use all of it.

- **CPUs**: a number of CPUs' worth of time, whole or not: `2`, `0.5`.
  A runner using more is slowed down, not stopped.
- **Memory**: a size, as Docker writes sizes: `4g`, `512m`, `1.5g`
  (`k`, `m`, `g` and `t` are kibibytes, mebibytes, gibibytes and
  tebibytes). A job that would use more is killed, and fails.

They are Docker's own limits on the runner's container
(`docker run --cpus --memory`), and the runner's row says what they are.
A runner given a Docker of its own has them on that Docker too (see
[Docker in jobs](#a-docker-of-its-own)).

**Docker.** Which Docker engine the runner's jobs are given, to build
images and run containers with:

- **No Docker**, unless another is chosen: the `docker` command in
  GitHub's image then has no engine to talk to.
- **A Docker of its own**: an engine that runs beside the runner, for
  its jobs alone, and is deleted with it. Its jobs can mount their
  files into the containers they start, and use `container:` and
  `services:`. It takes a privileged container for each such runner,
  and every such runner pulls its images anew.
- **This host's Docker**: the engine the runner itself runs on, with
  every container and image on it. Its jobs can then do anything on
  the host that root can.

Neither engine is for workflows you do not trust: see
[security.md](security.md#what-runners-can-do). The runner's row says
which its jobs use: *Its jobs use a Docker of its own*, or *Its jobs
use this host's Docker*. How each works, and what does not, is under
[Docker in jobs](#docker-in-jobs).

**GPU.** Ticking **Give its jobs this host's GPUs** gives the runner's
jobs the host's graphics cards, to render (OpenGL, Vulkan), encode and
decode video, and compute (OpenCL, ROCm, CUDA) on them. The runner's
row then says *Its jobs use this host's GPUs*. Creating the runner fails
if the host has no GPU to give. How it works, and which GPUs are given,
is under [GPUs in jobs](#gpus-in-jobs).

**Image.** The panel runs GitHub's official runner image,
`ghcr.io/actions/actions-runner:latest` unless configured otherwise
(`GRS_GITHUB_IMAGE`). When more images are configured, the form offers
a choice.

**Create runner** then:

1. pulls the image, if Docker does not have it (the first time takes a
   while: it is over 2 GB unpacked);
2. for a runner given a Docker of its own, pulls that Docker's image
   too if it is missing, and creates and starts its container,
   `git-runner-swarm-<id>-docker`, with the volumes the two share;
3. creates the runner's container, `git-runner-swarm-<id>`, and starts
   it;
4. the container registers the runner with GitHub, then waits for jobs.

The runner appears in the panel at once; it shows as **Idle** under the
repository's or organization's **Settings › Actions › Runners** a few
seconds later. If it never does, see
[Troubleshooting](#troubleshooting).

The same is available to scripts through the [API](api.md#post-apirunners).

## Using a runner in workflows

Select the runner in a job's `runs-on`, by `self-hosted` or by its
labels, all of which it must have:

```yaml
jobs:
  train:
    runs-on: [self-hosted, gpu]
    steps:
      - uses: actions/checkout@v7
      - run: ./train.sh
```

GitHub's image is deliberately small. It is Ubuntu with the runner, and
little else:

- `git`, `curl`, `jq`, `unzip` and `sudo` (without a password) are
  there;
- compilers (`gcc`, `make`), language runtimes, and everything else a
  GitHub-hosted runner comes with are not;
- the `docker` command (with `buildx`, but not `compose`) is there, but
  no Docker engine to use, unless the runner was given one.

So jobs install what they need, with the `actions/setup-*` actions
(Node, Python, Go, Java, …) or `sudo apt-get install`. On a persistent
runner, what one job installs stays for the next.

### Docker in jobs

A runner's jobs have a Docker engine to use only when the runner was
created with one: one of its own, or the host's.

|                                                 | A Docker of its own               | This host's Docker                     |
| ----------------------------------------------- | --------------------------------- | -------------------------------------- |
| `docker build`, `docker run`                    | yes                               | yes                                    |
| Mounting the job's files, `-v "$PWD:/src"`      | yes                               | no                                     |
| `container:` jobs and `services:`               | yes                               | no                                     |
| A port a job's container publishes              | is on the runner's `localhost`    | is on the host                         |
| What jobs see                                   | what they made themselves         | every container, image and volume of the host |
| What jobs leave                                 | is deleted with the runner        | stays on the host                      |
| Images                                          | pulled by each runner, for itself | the host's, shared                     |
| What it takes                                   | a privileged container per runner | the host's socket in the runner        |
| A job that means to can take over the host      | yes                               | yes, with one command                  |

#### A Docker of its own

Beside the runner's container, the panel runs a second one,
`git-runner-swarm-<id>-docker`: Docker's own image of its engine
(`docker:29-dind`, unless
[`GRS_DIND_IMAGE`](configuration.md#grs_dind_image) says otherwise),
privileged, as an engine has to be. The `docker` commands of the
runner's jobs talk to that engine, and what they start are its
containers, beside the runner and not inside it. So the two are made to
hold the same things at the same places:

- **the engine's socket**, at `/var/run/docker.sock` in both, which the
  runner's user may use;
- **the runner's work directory**, `/home/runner/_work`, the same files
  at the same path in both. Everything a job works on is under it: its
  checkout (`$GITHUB_WORKSPACE`), its temporary files (`$RUNNER_TEMP`),
  the actions and tools it downloads. A path under it means to the
  engine what it means to the job;
- **the network**: the runner is in its engine's, so a port a container
  publishes is on the runner's own `localhost`, as on a GitHub-hosted
  runner.

The engine is also given a copy of the Node that GitHub's image comes
with, which the runner hands the containers of a `container:` job to
run JavaScript actions in them.

```yaml
jobs:
  build:
    runs-on: [self-hosted, docker]
    # The steps run in this container, which the runner's Docker starts.
    container: node:24
    steps:
      - uses: actions/checkout@v7
      - run: npm ci && npm run build

  test:
    runs-on: [self-hosted, docker]
    services:
      postgres:
        image: postgres:18
        env:
          POSTGRES_PASSWORD: postgres
        ports:
          - 5432:5432
    steps:
      - uses: actions/checkout@v7
      - run: ./run-tests.sh
        env:
          # What a service publishes is on the runner's own localhost.
          DATABASE_URL: postgres://postgres:postgres@localhost:5432/postgres

  image:
    runs-on: [self-hosted, docker]
    steps:
      - uses: actions/checkout@v7
      - run: docker build -t my-app .
      # The job's own files, mounted into a container the job starts.
      - run: docker run --rm -v "$PWD:/src" my-app /src/run-tests.sh
```

Label such runners (`docker`, here) so the workflows that need them
pick them. Worth knowing:

- **Only the work directory is shared.** `docker run -v /tmp/data:/data`
  or `-v "$HOME/.cache:/cache"` mounts the engine's own, empty,
  directory. Keep what a container must see under `$GITHUB_WORKSPACE`
  or `$RUNNER_TEMP`.
- **Every runner pulls its own images.** Nothing is shared with the
  host's images, or between runners. A persistent runner keeps what it
  pulled and built for its next job; deleting a runner deletes its
  engine, with every image, container and volume its jobs left there.
- **The runner's limits are its Docker's too.** The CPUs and memory a
  runner is limited to hold its own container, where steps run unless
  the job is a `container:` one, and again its Docker's container,
  where every container its jobs start runs: the two together may use
  up to twice the limit. An engine needs memory of its own: with less
  than a few hundred megabytes, it fails before any job does.
- **It goes well with One job runners.** Each job then gets an engine
  nothing ran in before. The engine of a runner that is done with its
  job keeps running until the runner is deleted.
- **The runner waits for its Docker**, up to two minutes, before it
  takes jobs: the engine starts with the runner, and takes a few
  seconds to listen.
- **It is not a sandbox**: see
  [security.md](security.md#what-runners-can-do).

#### This host's Docker

A runner given the host's Docker has the host's Docker socket mounted at
`/var/run/docker.sock`, and its user joins the group owning the socket,
so `docker` commands in its jobs talk to the host's engine:

```yaml
jobs:
  image:
    runs-on: self-hosted
    steps:
      - uses: actions/checkout@v7
      - run: docker build -t my-app .
      - run: docker run --rm my-app ./run-tests.sh
```

What the jobs start are the host's containers, next to the runner's, not
inside it. So:

- **Bind mounts of the job's files do not work**: `docker run -v
  "$PWD:/src"` mounts the host's `$PWD`, which does not exist there. Copy
  files in with the build context, `COPY` in a Dockerfile, or `docker cp`.
- **`container:` jobs and `services:` do not work**, for the same reason:
  the runner mounts its work directory into them by path.
- **What jobs leave stays**: images, volumes and containers a job does
  not remove are left on the host, and deleting the runner does not
  remove them.

The socket mounted is `/var/run/docker.sock` on the host, unless
`GRS_RUNNER_DOCKER_SOCKET` says otherwise (for rootless Docker, for
example).

Whichever Docker a runner has, **`docker compose` is not in GitHub's
image**: install it in the job, or use an image of your own (see
[configuration.md](configuration.md#grs_github_image)).

### GPUs in jobs

A runner given the host's GPUs has the GPUs' device files in its
container, at the paths they have on the host, and its user joins the
groups owning them, so its jobs can use the GPUs as the host's own users
can. Which GPUs are given is the panel's setting,
[`GRS_RUNNER_GPUS`](configuration.md#grs_runner_gpus): `/dev/dri`
unless set, which is how AMD's and Intel's GPUs are used; `/dev/kfd`
besides it for ROCm; `nvidia` for NVIDIA's.

GitHub's image has the device, but none of the libraries that drive it:
jobs install them, as they install anything else. For an AMD or Intel
GPU, Mesa's:

```yaml
jobs:
  render:
    runs-on: [self-hosted, gpu]
    steps:
      - run: |
          sudo apt-get update
          sudo apt-get install -y mesa-vulkan-drivers vulkan-tools
      - run: vulkaninfo --summary   # names the host's GPU
```

For an NVIDIA GPU, the NVIDIA Container Toolkit mounts the driver's
libraries and `nvidia-smi` into the container; CUDA's own libraries are
the job's to install, or come with the framework (PyTorch's wheels, for
one).

Labelling such runners `gpu` lets workflows ask for them, as above. The
GPUs are shared: every runner given them, and the host itself, use the
same GPUs at once, and nothing limits how much of a GPU's memory one job
takes.

## Reading the panel

![The panel, listing the runners of two organizations](images/runners.png)

At the top, a lamp per runner, worst first, and the counts in words:
the state of every runner at a glance. Below, one rack per owner (the
organization or user in the runner's URL), owners in alphabetical order,
each rack's runners newest first.

Each row is one runner: its lamp and status, what it serves (a
repository, or *Every repository* of the owner, and *one job at a time*
for an ephemeral runner), its labels, when it was created, and what can
be done with it.

| Lamp   | Status                              | What it means                                                                                     |
| ------ | ----------------------------------- | ------------------------------------------------------------------------------------------------- |
| green  | Running                             | The container runs: the runner is registered, or registering.                                     |
| amber, blinking | Restarting after exiting with *n* | The runner exited with code *n* and Docker is starting it again, over and over. Something is wrong. |
| red    | Could not register                  | GitHub refused the runner's token, or could not be reached. The runner is stopped; its logs say why. |
| red    | Failed, exited with *n*             | The runner exited with code *n* and will not be restarted.                                        |
| red    | Dead                                | Docker could not stop or remove the container cleanly.                                            |
| grey   | Stopped                             | A persistent runner, stopped from the panel (or by Docker).                                       |
| grey   | Done with its job                   | An ephemeral runner that took its one job and exited.                                             |
| grey   | Created, not started / Paused       | The container exists but does not run.                                                            |

The status is the container's, not GitHub's: a runner can run in its
container while GitHub shows it offline, for example while it is still
registering, or when it cannot reach GitHub.

The panel asks for the runners again every five seconds, so what a
runner does on its own (finish its job, fail) shows within a few
seconds, without reloading.

It follows the system's light or dark appearance, and works on a phone:

<img src="images/runners-phone.png" alt="The panel on a phone, in dark mode" width="320">

## Finding runners

Above the racks:

- **Search** finds runners whose name or URL contains the text;
- **Owner** keeps one owner's runners;
- **Repository** keeps one repository's runners, among the chosen owner's;
- **Status**: running, restarting, stopped or failed, and the rarer ones;
- **Label** keeps runners with one extra label (shown once any runner
  has one).

Filters combine: a runner is shown only when it matches all of them.
**Clear filters** shows every runner again. The lamps and counts at the
top always count every runner, filtered or not.

## Stopping, starting and deleting

**Stop** stops the runner's container. The runner is given
`GRS_STOP_TIMEOUT` seconds (30 by default) to stop cleanly, cancelling
the job it is running, before it is killed. GitHub shows it offline
until it is started again. Docker does not restart a stopped runner,
not even after a reboot. A runner's own Docker is stopped after it, and
started before it: what its jobs left in it is still there.

**Start** starts a stopped runner's container again. It needs no new
token: the runner's registration is kept in its container. A runner
that could not register has none, so starting it tries to register it
again, with the token it was created with.

**Delete**, after a confirmation in the row, removes the runner's
container (stopping it first) and everything in it, and with it the
runner's own Docker, if it has one: its container, the images and
containers its jobs left there, and the work directory. GitHub keeps
listing the runner, offline, until it drops it on its own (a day for an
ephemeral runner, two weeks for another), or until it is removed by
hand:

- in the repository's or organization's **Settings › Actions ›
  Runners**, from the runner's menu; or
- with the GitHub CLI:

  ```sh
  gh api repos/OWNER/REPOSITORY/actions/runners --jq '.runners[] | "\(.id) \(.name) \(.status)"'
  gh api -X DELETE repos/OWNER/REPOSITORY/actions/runners/RUNNER_ID
  ```

  (`orgs/ORGANIZATION/…` for an organization's runner).

A runner created again under the same name takes the offline one's
place, so removing it first is not necessary.

A runner's URL, name, labels, kind, limits and Docker cannot be changed: delete it and
create it again, with a new token.

## Runners outlive the panel

Each runner is a container of its own, with everything the panel knows
of it in the container's labels. So:

- stopping, upgrading or deleting the panel leaves runners running;
- a new panel, on the same Docker, finds every runner again;
- after a reboot, Docker starts persistent runners again (but not the
  ones that were stopped), and the panel with them. A runner's own
  Docker is started first, and its runner then joins it.

## Looking inside a runner

**Logs**, in a runner's row, opens what the runner has written lately:
its last 200 lines, registering with GitHub, connecting, and the jobs it
runs, oldest first, with the newest kept in view as they come, every
few seconds. Scrolled up, the log stays where it was. The **Logs**
button is there whatever the runner is doing, so a runner that failed
or keeps restarting can say why.

![The logs of a runner, beside the panel](images/runner-logs.png)

From a shell, a runner's container is `git-runner-swarm-<id>`, its id being the one
the API gives (or the end of its container's name in `docker ps`):

```sh
# Every runner's container.
docker ps -a --filter label=git-runner-swarm.managed=true

# What a runner says: registering, connecting, the jobs it runs.
docker logs -f git-runner-swarm-<id>

# Everything the panel stores about a runner.
docker inspect --format '{{json .Config.Labels}}' git-runner-swarm-<id>

# The Docker of a runner's own: what the engine says, and what it holds.
docker logs git-runner-swarm-<id>-docker
docker exec git-runner-swarm-<id>-docker docker ps --all
```

The panel's own logs:

```sh
docker compose logs -f panel
```

## Troubleshooting

**A new runner shows *Could not register*, and never appears on
GitHub.** Its **Logs** say why; most often:

- the token expired (an hour after GitHub showed it);
- the token is for another repository or organization than the URL;
- the URL is a personal account's, which GitHub has no runners for;
- the host could not reach GitHub.

The panel stops such a runner rather than leave Docker to restart it
for ever. If what kept it from registering has passed and its token
still lasts, **Start** tries again. Otherwise delete the runner, get a
fresh token, and create it again.

**A runner shows *Restarting after exiting with …*.** It registered,
and keeps failing at its work: its **Logs** say how. Docker starts it
again each time, until it is stopped or deleted.

**A runner shows *Running* but GitHub shows it *Offline*.** It may
still be registering (give it a few seconds), or it cannot reach
GitHub: check its logs, and the host's network.

**Creating a runner fails with *already serves*.** Another runner in the
panel has that name for that URL, ignoring case. Choose another name, or
delete the other runner first.

**Creating a runner fails with *could not be pulled*.** Docker could not
pull the image: check the host can reach the registry (`docker pull
ghcr.io/actions/actions-runner:latest`), and the image name if
`GRS_GITHUB_IMAGE` is set.

**Creating a runner fails with *could not give the runner the host's
GPUs*.** The host lacks a device
[`GRS_RUNNER_GPUS`](configuration.md#grs_runner_gpus) names: no
`/dev/dri` on a host without a GPU, or whose GPU's driver is not
loaded; no `/dev/kfd` without ROCm's. `ls -l /dev/dri /dev/kfd` on the
host shows what it has. With `nvidia`, *could not select device driver*
means the NVIDIA Container Toolkit is not installed, or not set up for
Docker.

**Creating a runner fails with *could not give the runner a Docker of
its own*.** The rest of the message is Docker's own. Most often the
host's Docker does not run privileged containers (rootless Docker, or
a host that forbids them): such a host cannot give runners a Docker of
their own. *Could not be pulled*, naming `docker:29-dind`, is the
engine's image: check the host reaches Docker Hub, and the image's name
if [`GRS_DIND_IMAGE`](configuration.md#grs_dind_image) is set.

**Jobs fail with *Cannot connect to the Docker daemon* on a runner
given a Docker of its own.** Its engine is not running, or not yet:
`docker logs git-runner-swarm-<id>-docker` says why. Too small a memory
limit is one reason, as the limit is the engine's too. **Stop** and
**Start** start both again, the engine first.

**A runner given a Docker of its own restarts on its own.** Its
Docker's container was restarted without it, after the engine failed or
by hand, and took the network the runner was in with it. The panel
restarts such a runner when it next lists the runners, so that it
reaches GitHub again.

**The panel shows *The panel's server cannot be reached*.** The panel's
container stopped. `docker compose ps` and `docker compose logs panel`
say why.

**The browser shows *this panel is not served as …* instead of the
panel.** The panel is being reached by a name it was not told, behind a
proxy for one: list the name in
[`GRS_ALLOWED_HOSTS`](configuration.md#grs_allowed_hosts). By
`localhost` or an IP address, it needs none.

**`docker ps` shows the panel as *unhealthy*.** It serves, but cannot
reach Docker: the socket is no longer the one it was given, or Docker
does not answer. `docker inspect --format '{{json .State.Health}}'` on
the panel's container says what its last checks found.

**The panel exits at start, saying Docker cannot be reached.** The
Docker socket is not mounted into its container, or `DOCKER_HOST`
points somewhere Docker is not. Check the `volumes` of
`compose.yaml`.

**The panel exits at start, naming a variable.** That variable is set to
something it cannot use; the message says what it expects. See
[configuration.md](configuration.md).

## Removing everything

1. Delete every runner from the panel. From a shell, without the
   panel, the runners go first, then what makes up the Docker of those
   that have one of their own: its containers, with what they hold, and
   the volumes they shared.

   ```sh
   docker rm -f $(docker ps -aq --filter label=git-runner-swarm.managed=true)
   docker rm -f -v $(docker ps -aq --filter label=git-runner-swarm.engine-of)
   docker volume rm $(docker volume ls -q --filter label=git-runner-swarm.engine-of)
   ```
2. Remove their registrations on GitHub, if you would rather not wait
   for GitHub to drop them ([see above](#stopping-starting-and-deleting)).
3. Stop the panel and remove its image:
   `docker compose down --rmi all`.
4. Optionally, remove the runner image, and the image of the runners'
   own Docker: `docker rmi ghcr.io/actions/actions-runner:latest docker:29-dind`.
