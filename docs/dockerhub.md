# git-runner-swarm

A web panel for self-hosted GitHub Actions runners. Each runner is a
Docker container running GitHub's official runner image: create runners
from a registration token, see at a glance which are running and which
are failing, read their logs, and start, stop or delete them.

![The panel listing the runners of two organizations, with their statuses](https://raw.githubusercontent.com/otsobide/git-runner-swarm/main/docs/images/runners.png)

## Getting started

On a Linux host with Docker, amd64 or arm64:

```sh
docker run -d --name git-runner-swarm --restart unless-stopped \
  -p 127.0.0.1:8080:8080 \
  -v /var/run/docker.sock:/var/run/docker.sock \
  otsobide/git-runner-swarm
```

Or with Compose, in a `compose.yaml`, then `docker compose up -d`:

```yaml
services:
  panel:
    image: otsobide/git-runner-swarm:latest
    restart: unless-stopped
    ports:
      - "127.0.0.1:8080:8080"
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock
```

Open <http://localhost:8080>. Then, for each runner:

1. On GitHub, open the repository's **Settings › Actions › Runners ›
   New self-hosted runner** (or the organization's), and copy the token
   from the `./config.sh --url … --token …` command shown there. It is
   valid for an hour.
2. In the panel, choose **New runner**, paste the repository's URL and
   the token, give the runner a name, and choose **Create runner**.
3. In a workflow, pick it with `runs-on: self-hosted`, or by its labels.

The panel pulls GitHub's runner image the first time it is needed,
showing how far along the pull is, and the runner registers with GitHub
as its container starts.

## What it does

- **Creates runners** for a repository, or for every repository of an
  organization, with labels, taking job after job or a single job each.
- **Shows every runner**, grouped by organization or user, each with a
  status lamp: running, restarting, failed, stopped.
- **Knows which runners are at work on a job**, naming the job when it
  can, and asks before stopping or deleting a runner in the middle of
  one.
- **Shows each runner's logs** as they are written, each line with
  its time, and downloads them whole, so a runner that fails says why.
- **Asks GitHub itself, if given a token**, which it does not need: it
  then gets each runner's registration token, removes deleted runners
  from GitHub, shows what GitHub says of each, and replaces a runner
  taking one job with a new one after each job. See
  [an account on GitHub](https://github.com/otsobide/git-runner-swarm/blob/main/docs/usage.md#an-account-on-github),
  and [what the token can do](https://github.com/otsobide/git-runner-swarm/blob/main/docs/security.md#the-panels-github-token).
- **Gives a runner's jobs Docker**, only when asked: an engine of the
  runner's own, beside it and deleted with it, where `container:` jobs
  and `services:` work; or the host's. How each works is in the
  [usage guide](https://github.com/otsobide/git-runner-swarm/blob/main/docs/usage.md#docker-in-jobs).
- **Limits** the CPU and memory each runner may use, and, only when
  asked, gives a runner's jobs the host's GPUs (AMD, Intel or NVIDIA)
  to render and compute on.
- **Stores nothing but Docker**: a runner is a container, with its
  definition in the container's labels. The panel can be stopped or
  upgraded while the runners carry on.

## Tags

- `latest`: the latest release.
- `X.Y`, such as `0.2`: the latest release of that minor version.
- `X.Y.Z`, such as `0.2.2`: one release, never moved.

Every tag is built for `linux/amd64` and `linux/arm64`. To upgrade:
`docker pull`, then recreate the container (`docker compose pull &&
docker compose up -d`). Runners keep running while the panel is
replaced.

## Configuration

Environment variables, each optional:

| Variable                   | Default                                 | What it is                                                     |
| -------------------------- | --------------------------------------- | -------------------------------------------------------------- |
| `GRS_GITHUB_IMAGE`         | `ghcr.io/actions/actions-runner:latest` | The image GitHub runners run: a pinned tag, a mirror, your own. |
| `GRS_STOP_TIMEOUT`         | `30`                                    | Seconds a runner is given to stop cleanly before it is killed. |
| `GRS_RUNNER_DOCKER_SOCKET` | `/var/run/docker.sock`                  | Docker's socket on the host, for runners given Docker.         |
| `GRS_RUNNER_GPUS`          | `/dev/dri`                              | The GPUs runners given the host's get: device paths, `nvidia`. |
| `GRS_GITHUB_TOKEN`         | none                                    | A personal access token of GitHub's, optional: the panel's account there. |
| `GRS_GITHUB_API`           | `https://api.github.com`                | Where GitHub's API is: an Enterprise Server's, with `GRS_GITHUB_URL`. |
| `GRS_DIND_IMAGE`           | `docker:29-dind`                        | The image the Docker of a runner's own runs from: a pinned tag, a mirror. |
| `GRS_LISTEN`               | `0.0.0.0:8080`                          | The address the panel listens on, in its container.            |
| `GRS_ALLOWED_HOSTS`        | none                                    | The names the panel is reached by, besides `localhost` and IP addresses. |
| `GRS_PASSWORD`             | none                                    | The password the panel asks for, 8 characters or more. Without one, it asks for none. |
| `RUST_LOG`                 | `info`                                  | How much the panel logs.                                       |

Every setting, with recipes, is in the
[configuration guide](https://github.com/otsobide/git-runner-swarm/blob/main/docs/configuration.md).

## Before you expose it

Whoever can reach the panel controls the host's Docker, which is root on
the host, and the panel asks for a password only when it is given one
(`GRS_PASSWORD`). Publish its port on `127.0.0.1` only, as above, and
reach it through an SSH tunnel, or put it behind a proxy that serves it
over HTTPS, and tell the panel the name it is then reached by
(`GRS_ALLOWED_HOSTS`). A password alone does not make it safe to
publish: it is one password for everyone, and the panel speaks plain
HTTP, so it crosses the network as it is typed. The jobs of a runner
given the host's Docker are as much root on the host, and a Docker of
the runner's own, which runs privileged, is no sandbox either. See the
[security guide](https://github.com/otsobide/git-runner-swarm/blob/main/docs/security.md).

## More

- Source, issues and documentation:
  [github.com/otsobide/git-runner-swarm](https://github.com/otsobide/git-runner-swarm)
- [Usage guide](https://github.com/otsobide/git-runner-swarm/blob/main/docs/usage.md):
  creating and managing runners in depth, statuses, troubleshooting.
- [API](https://github.com/otsobide/git-runner-swarm/blob/main/docs/api.md):
  the JSON API the panel is built on, for scripts.
- [Changelog](https://github.com/otsobide/git-runner-swarm/blob/main/CHANGELOG.md)
