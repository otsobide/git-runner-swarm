# git-runner-swarm

A web panel for self-hosted GitHub Actions runners. Each runner is a
Docker container running GitHub's official runner image. You create
runners from a registration token, see at a glance which are running
and which are failing, and start, stop or delete them.

![The panel listing the runners of two organizations, with their statuses](docs/images/runners.png)

## What it does

- **Creates runners** for a repository, or for every repository of an
  organization, with labels, taking job after job or a single job each.
  It pulls GitHub's runner image the first time it is needed, showing
  how far along the pull is, and again when asked to update it.
- **Shows every runner**, grouped by organization or user, each with a
  status lamp: running, restarting, failed, stopped.
- **Starts, stops and deletes** runners, and finds them by name, URL,
  owner, repository, status or label.
- **Knows which runners are at work on a job**, naming the job when it
  can, and asks before stopping or deleting a runner in the middle of
  one.
- **Shows each runner's logs** as they are written, each line with
  its time, and downloads them whole, so a runner that fails says why.
- **Asks GitHub itself, if given a token**, which it does not need: it
  then gets each runner's registration token, removes deleted runners
  from GitHub, shows what GitHub says of each (idle, busy, offline),
  and replaces a runner taking one job with a new one after each job.
- **Gives a runner's jobs Docker**, only when asked: an engine of the
  runner's own, beside it and deleted with it, where `container:` jobs,
  `services:` and mounts of the job's files work; or the host's.
- **Limits** the CPU and memory each runner may use, and, only when
  asked, gives a runner's jobs the host's GPUs (AMD, Intel or NVIDIA)
  to render, encode video and compute on.
- **Stores nothing but Docker**: a runner is a container, with its
  definition in the container's labels. The panel can be stopped or
  upgraded while the runners carry on.
- **Runs as one small container** (about 60 MB, for amd64 and arm64): a
  Rust backend and a Vue panel, given the host's Docker socket. Light
  and dark mode, on a desktop or a phone.
- **Asks for a password**, when it is given one: a login for the panel,
  and the same password for scripts that use its API.

## Quick start

On a Linux host with Docker, amd64 or arm64, run the image published on
[Docker Hub](https://hub.docker.com/r/otsobide/git-runner-swarm):

```sh
docker run -d --name git-runner-swarm --restart unless-stopped \
  -p 127.0.0.1:8080:8080 \
  -v /var/run/docker.sock:/var/run/docker.sock \
  otsobide/git-runner-swarm
```

or, with this repository's [`compose.yaml`](compose.yaml), `docker
compose up -d`. Open <http://localhost:8080>. Then, for each runner:

1. On GitHub, open the repository's **Settings › Actions › Runners ›
   New self-hosted runner** (or the organization's), and copy the token
   from the `./config.sh --url … --token …` command shown there. It is
   valid for an hour.
2. In the panel, choose **New runner**, paste the repository's URL and
   the token, give the runner a name, and choose **Create runner**.
3. In a workflow, pick it with `runs-on: self-hosted`, or by its labels.

![The form a runner is created from](docs/images/new-runner.png)

The runner registers with GitHub as its container starts, and shows as
*Idle* in the repository's runners a few seconds later.

Step 1 can be left to the panel: given a personal access token of
yours, it asks GitHub for each runner's token. It is optional, and not
a small thing to hand over: see
[an account on GitHub](docs/usage.md#an-account-on-github).

## Before you expose it

Whoever can reach the panel controls the host's Docker, which is root
on the host, and the panel asks for a password only when it is given
one (`GRS_PASSWORD`). `compose.yaml` publishes it on localhost only:
reach it through an SSH tunnel, or put it behind a proxy that serves it
over HTTPS, and tell the panel the name it is then reached by
(`GRS_ALLOWED_HOSTS`). A password alone does not make it safe to
publish: the panel speaks plain HTTP, and the password crosses the
network as it is typed. The jobs of a runner given the host's Docker
are as much root on the host, and a Docker of the runner's own, which
runs privileged, is no sandbox either. See [security](docs/security.md), also
for what self-hosted runners mean for public repositories.

## Documentation

Using it:

- [Usage](docs/usage.md): creating and managing runners in depth,
  statuses, troubleshooting.
- [Configuration](docs/configuration.md): every setting; pinning or
  customizing the runner image.
- [Security](docs/security.md): keeping the panel private, the
  password, tokens, what a GitHub token given to the panel can do,
  public repositories.
- [API](docs/api.md): the JSON API, for scripts.

Working on it:

- [Architecture](docs/architecture.md): how it is built, and why.
- [Development](docs/development.md): setting up, conventions, git flow.
- [Testing](docs/testing.md): every level of tests, and CI.
- [Extending](docs/extending.md): another runner image, forge, engine,
  or account on a forge.

## Status

GitHub Actions runners only, for now; Gitea and Forgejo runners are
planned, as adapters of their own. Known limitations:

- Deleting a runner does not remove it from GitHub's list unless the
  panel is given a GitHub token: without one, GitHub drops it, offline,
  after a while, or it can be removed by hand.
- The panel's account on GitHub is a personal access token; a GitHub
  App, narrower, is not supported yet.
- The login is one password shared by everyone who uses the panel, not
  accounts, and the panel serves plain HTTP: beyond localhost, it
  still belongs behind a tunnel or a proxy that serves HTTPS.

What changed in each release is in the [changelog](CHANGELOG.md).
