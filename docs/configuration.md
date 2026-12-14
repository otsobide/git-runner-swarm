# Configuration

The panel is configured with environment variables, each optional: left
unset (or set empty), each has a default that suits running the panel
with the repository's `compose.yaml`.

| Variable           | Default                                 | What it is                                                       |
| ------------------ | --------------------------------------- | ---------------------------------------------------------------- |
| `GRS_LISTEN`       | `0.0.0.0:8080`                          | The address and port the server listens on.                      |
| `GRS_ALLOWED_HOSTS` | none                                   | The names the panel is reached by, besides `localhost` and IP addresses. |
| `GRS_WEB_DIR`      | `/srv/web` in the image; none otherwise | The built web panel. Without one, the server is the API alone.   |
| `GRS_RUNTIME`      | `docker`                                | `docker`, or `memory` to try the panel with nothing running.     |
| `GRS_GITHUB_IMAGE` | `ghcr.io/actions/actions-runner:latest` | The image GitHub runners run.                                    |
| `GRS_STOP_TIMEOUT` | `30`                                    | Seconds a runner is given to stop cleanly before it is killed.   |
| `GRS_RUNNER_DOCKER_SOCKET` | `/var/run/docker.sock`          | Where Docker's socket is on the host, for runners given Docker.  |
| `GRS_RUNNER_GPUS`  | `/dev/dri`                              | The GPUs runners given the host's are given.                     |
| `GRS_PASSWORD`     | none                                    | The password the panel asks for. Without one, it asks for none.  |
| `GRS_GITHUB_TOKEN` | none                                    | A personal access token of GitHub's: the panel's account there.  |
| `GRS_GITHUB_API`   | `https://api.github.com`                | Where GitHub's API is: where the token is sent.                  |
| `GRS_GITHUB_URL`   | `https://github.com`                    | Where the GitHub the token is of is: the runners it is used for. |
| `GRS_DIND_IMAGE`   | `docker:29-dind`                        | The image the Docker of a runner's own runs from.                |
| `DOCKER_HOST`      | the local socket                        | Where Docker is, as for the Docker CLI.                          |
| `RUST_LOG`         | `info`                                  | How much the panel logs.                                         |

A variable set to something the panel cannot use stops it at start,
with a message naming the variable and what it expects:

```
2026-11-09T10:23:23.306469Z ERROR git_runner_swarm: GRS_RUNTIME is `podman`, which is not docker or memory
```

## Setting them

With Compose, under the service's `environment` in `compose.yaml`, or in
a `compose.override.yaml` beside it, which Compose merges in on its own
and which keeps local settings out of the repository's file:

```yaml
# compose.override.yaml
services:
  panel:
    environment:
      GRS_GITHUB_IMAGE: ghcr.io/actions/actions-runner:2.338.2
      GRS_STOP_TIMEOUT: "60"
```

Then `docker compose up -d` again. With `docker run`, pass each with
`-e NAME=value`.

## `GRS_LISTEN`

The address inside the panel's container. Where the panel can be reached
*from* is decided by the published port, in `compose.yaml`:

```yaml
    ports:
      - "127.0.0.1:8080:8080"   # this host only (the default)
      - "127.0.0.1:9000:8080"   # this host only, on port 9000 instead
```

Publishing it on every interface (`"8080:8080"`) hands control of the
host's Docker to anyone who can reach the port: see
[security.md](security.md) first.

## `GRS_ALLOWED_HOSTS`

The names the panel is reached by, separated by commas, each a host's
name alone, with no scheme, port or path: `runners.example.com`, or
`runners.example.com,runners.lan`. None unless set.

The panel answers only what is sent to a name it is served as. It needs
telling none of these:

- `localhost`, and any name under it (`panel.localhost`);
- any IP address (`127.0.0.1`, `192.168.1.20`, `[::1]`).

So a panel reached at <http://localhost:8080>, directly or through an
SSH tunnel, needs nothing set. A panel reached by a name of its own,
behind a proxy for one, needs that name here, or it refuses every
request with `403` and says so:

```json
{"error": "this panel is not served as `runners.example.com`; to reach it by that name, list the name in GRS_ALLOWED_HOSTS"}
```

```yaml
# compose.override.yaml
services:
  panel:
    environment:
      GRS_ALLOWED_HOSTS: runners.example.com
```

The same names are the pages the panel takes requests from: a request
a page of any other site sends is refused too. Why the panel checks
either is in [security.md](security.md#the-names-the-panel-answers-to).

## `GRS_WEB_DIR`

Where the built web panel is. The image sets it to `/srv/web`, where it
copies the panel. Unset, the server answers the API alone, which is how
it runs in development, beside Vite's dev server (see
[development.md](development.md)).

## `GRS_RUNTIME`

- `docker`: runners are containers of the Docker engine at
  `DOCKER_HOST`. The panel checks Docker answers before it serves, and
  exits if it does not.
- `memory`: runners are kept in the panel's memory. Nothing runs, nothing
  is pulled, and everything is lost when the panel stops: for trying the
  panel, or the API, with no Docker at all.

## `GRS_GITHUB_IMAGE`

The image GitHub runners are created from. It must be GitHub's official
runner image or one laid out like it: the runner in `/home/runner`, with
its `config.sh` and `run.sh`, and `bash`.

The panel tells which job a runner is running from what GitHub's runner
writes to its output. An image that sends the runner's output
elsewhere, or changes it, still runs jobs, but its runners are shown as
*Running* and no more, and are stopped without the question a job would
raise.

The panel pulls an image when Docker does not have it, and again only
when asked to, with **Update image** in the form a runner is created
from (see [usage.md](usage.md#updating-the-image)). A runner keeps the
image it was created from. So:

- changing the variable changes the image of runners created afterwards,
  not of existing ones;
- `latest` is pulled once and does not move by itself: update the
  image, then delete runners and create them again, to move them to a
  newer one. (The runner program inside updates itself when GitHub
  releases a new version, as any self-hosted runner does.)

**Pinning a version**, so every runner runs the same one:

```yaml
GRS_GITHUB_IMAGE: ghcr.io/actions/actions-runner:2.338.2
```

**A mirror**, for a host that cannot reach `ghcr.io`:

```yaml
GRS_GITHUB_IMAGE: registry.example.com/actions/actions-runner:2.338.2
```

**An image of your own**, for runners that come with the tools your
jobs need rather than installing them in every job. Build it from the
official one:

```Dockerfile
FROM ghcr.io/actions/actions-runner:2.338.2
USER root
RUN apt-get update \
 && apt-get install -y --no-install-recommends build-essential \
 && rm -rf /var/lib/apt/lists/*
USER runner
```

```sh
docker build -t my-runner:1 .
```

and set `GRS_GITHUB_IMAGE: my-runner:1`. An image Docker already has is
used as it is, and not pulled to create a runner, so an image built on
the host needs no registry. It cannot be updated from the panel, which
would pull it: build it again instead.

## `GRS_STOP_TIMEOUT`

How many seconds **Stop** and **Delete** give a runner to stop cleanly
(cancelling the job it is running and telling GitHub it is going
offline) before Docker kills it. A whole number, `0` or more.

## `GRS_RUNNER_DOCKER_SOCKET`

Where Docker's socket is **on the host**, for the runners whose jobs are
given the host's Docker to mount. It is a path on the host, not in the
panel's container: Docker resolves it when it creates a runner's
container. An absolute path; `/var/run/docker.sock` unless set.

Runners given Docker also join the group owning the socket, so their
user may use it. The panel finds that group from the socket it reaches
Docker at itself, which is the host's when it is mounted into the
panel's container, as `compose.yaml` does; it says which group at start,
or warns that it cannot tell (for an engine reached over the network).

For rootless Docker, mount its socket into the panel as below, and set
`GRS_RUNNER_DOCKER_SOCKET: /run/user/1000/docker.sock`.

## `GRS_RUNNER_GPUS`

The GPUs given to runners whose jobs are given the host's GPUs: device
files **on the host**, each an absolute path, and `nvidia`, separated by
commas. `/dev/dri` unless set.

| The host's GPUs              | Set it to           | What the runners' jobs get                                                                    |
| ---------------------------- | ------------------- | --------------------------------------------------------------------------------------------- |
| AMD or Intel                 | `/dev/dri`          | Rendering, video and compute as Mesa drives them: OpenGL, Vulkan, VA-API, OpenCL.             |
| AMD, with ROCm               | `/dev/dri,/dev/kfd` | ROCm's compute as well: HIP, and the frameworks built on it.                                  |
| NVIDIA                       | `nvidia`            | Every NVIDIA GPU, as `docker run --gpus all` gives them, with every capability of the driver. |
| NVIDIA and an integrated one | `/dev/dri,nvidia`   | Both.                                                                                         |

A device path is mapped into the runner's container at the same path,
and a directory, as `/dev/dri`, gives every device in it. Runners also
join the groups owning the devices (`video` and `render`, on most
hosts), so their user may open them. The panel cannot see the host's
devices from its own container, so it asks Docker: before creating a
runner given the GPUs, it runs a short-lived container of the runner's
image, given the same devices, to list their groups, and removes it.

`nvidia` takes the
[NVIDIA Container Toolkit](https://docs.nvidia.com/datacenter/cloud-native/container-toolkit/latest/install-guide.html)
on the host, set up for Docker (`nvidia-ctk runtime configure
--runtime=docker`, then restart Docker). The toolkit mounts the driver's
libraries and tools, as `nvidia-smi`, into the runner's container, and
the panel asks it for every capability of the driver (graphics and
video as well as compute) with `NVIDIA_DRIVER_CAPABILITIES=all`.

A host without a device the list names makes creating a runner given the
GPUs fail, saying which; runners not given them are not affected. The
panel says the list at start.

## `GRS_PASSWORD`

The password the panel asks for before it shows or does anything. None
unless set (or set empty): the panel then asks nothing of anyone, and
is used by whoever can reach it.

```yaml
# compose.override.yaml
services:
  panel:
    environment:
      GRS_PASSWORD: "a long password of your own"
```

At least 8 characters, or the panel stops at start, naming the variable
and never its value:

```
2026-12-12T10:23:23.306469Z ERROR git_runner_swarm: GRS_PASSWORD is shorter than 8 characters, which is too short for a password
```

It is taken exactly as it is written, spaces included. In a Compose
file, write a `$` in it as `$$`, or Compose takes what follows for a
variable of its own. Make it long: a few random words, or what a
password manager generates.

With a password set:

- the web panel shows a login form in its own place, then the panel to
  who gives the password, with a **Log out** button;
- the API answers `401` to everything but `GET /api/health`, which the
  image's health check asks, and `/api/session`, where one logs in,
  unless the request carries a session's cookie, or the password as a
  bearer token, as a script sends it (see
  [api.md](api.md#logging-in));
- a browser stays logged in for a week after the panel was last used in
  it, and until the panel restarts: sessions are kept in memory, so a
  restart or an upgrade has everyone log in again;
- changing the password takes a restart, and so logs everyone out.

It is one password for everyone who uses the panel, sent over plain
HTTP: what it protects, and why the panel still belongs on localhost or
behind a proxy that serves HTTPS, is in
[security.md](security.md#the-password).

## `GRS_GITHUB_TOKEN`

A personal access token of GitHub's, classic or fine-grained: the
panel's account on GitHub. None unless set, and the panel needs none:
without it, each runner is created from a registration token you copy
from GitHub, and the panel asks GitHub nothing.

With it, the panel:

- **asks GitHub for registration tokens**, so a runner is created
  without one;
- **removes a runner from GitHub** when it is deleted, rather than leave
  it listed there, offline;
- **shows what GitHub says of each runner**: idle, busy, offline, or
  not registered;
- **can replace a runner taking one job** with a new one after each job.

What the token must be allowed, and what holding it costs, is in
[security.md](security.md#the-panels-github-token); how each of the
four is used, in [usage.md](usage.md#an-account-on-github).

The token is a secret, so it is better kept out of `compose.yaml`. In a
file of its own, which only you can read (`chmod 600 github.env`):

```
# github.env
GRS_GITHUB_TOKEN=github_pat_…
```

```yaml
# compose.override.yaml
services:
  panel:
    env_file: github.env
```

Then `docker compose up -d` again: the panel says at start that it has
an account on GitHub. It does not ask GitHub anything until it needs
to, so a token GitHub refuses shows when a runner is first created or
listed, in the form or in the panel's log (see
[usage.md](usage.md#troubleshooting)).

A token set to something no token is (with a space in it, for one)
stops the panel at start, as any setting does, without repeating it.

## `GRS_GITHUB_API`

Where GitHub's API is. `https://api.github.com` unless set, which is
GitHub's own. It is the one place the panel's token is ever sent.

For a **GitHub Enterprise Server**, its API's address, and where the
server itself is, in [`GRS_GITHUB_URL`](#grs_github_url):

```yaml
GRS_GITHUB_API: https://github.example.com/api/v3
GRS_GITHUB_URL: https://github.example.com
```

The panel knows the API by the certificate authorities the image comes
with. For a server whose certificate is signed by an authority of your
own, mount that authority's certificate into the panel and name it in
`SSL_CERT_FILE`, which then replaces the image's:

```yaml
    volumes:
      - ./our-ca.pem:/etc/ssl/our-ca.pem:ro
    environment:
      SSL_CERT_FILE: /etc/ssl/our-ca.pem
```

An address that is not an `https` one is taken, for tests, but the
token is then sent unencrypted, and the panel warns of it at start.

Without a token, the variable changes nothing.

## `GRS_GITHUB_URL`

Where the GitHub the token is of is, as the URLs of its runners have
it. `https://github.com` unless set.

The panel uses its token only for runners whose URL starts with this
address. A runner of another GitHub (one of `github.com` on a panel
whose token is an Enterprise Server's, or the other way round) is
created with a registration token you give it, as on a panel without an
account, and is never named to the token's GitHub.

## `GRS_DIND_IMAGE`

The image the Docker of a runner's own runs from, for the runners
created with **A Docker of its own**: Docker's official image of its
engine in a container ("Docker in Docker"). `docker:29-dind` unless
set: the latest release of Docker 29, as it is when the image is first
pulled.

The panel starts a container of it beside each such runner, privileged,
as `dockerd --host=unix://… --group=…`, and gives it the runner's
restart policy and limits. So an image set here must take that command
as Docker's own does: a tag of it, a mirror of one, or an image built
from one.

As with the runners' image, it is pulled only when Docker does not have
it, and a runner's Docker keeps the image it was created from:

- changing the variable changes the engine of runners created
  afterwards, not of existing ones;
- `docker:29-dind` is pulled once and does not move by itself: `docker
  pull` it again, then recreate runners, to move them to a newer
  Docker 29.

**Pinning a version**, so every runner's Docker is the same one:

```yaml
GRS_DIND_IMAGE: docker:29.10.2-dind
```

**A mirror**, for a host that cannot reach Docker Hub:

```yaml
GRS_DIND_IMAGE: registry.example.com/library/docker:29-dind
```

An engine needs a privileged container. On a host whose Docker will
not run one, runners cannot be given a Docker of their own, whatever
the image: creating such a runner fails, saying what Docker refused.

## `DOCKER_HOST`

Where the Docker engine is, read as the Docker CLI reads it: unset, the
socket at `/var/run/docker.sock`; otherwise a `unix://` path or a
`tcp://` address.

With Compose, the simplest is to mount the engine's socket where the
panel looks for it. For rootless Docker, for example:

```yaml
    volumes:
      - /run/user/1000/docker.sock:/var/run/docker.sock
```

## `RUST_LOG`

How much the panel logs, to stderr (`docker compose logs panel`), as
[`tracing`'s filter](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html)
reads it:

| Value                     | Logs                                                         |
| ------------------------- | ------------------------------------------------------------ |
| `info`                    | Start, stop, and what went wrong.                            |
| `info,tower_http=debug`   | That, and every HTTP request with its status and duration.   |
| `debug`                   | Everything, from every library.                              |

Whatever `RUST_LOG` says, the Docker client (`bollard`) never logs below
`info`: from `debug` on it would log what it sends Docker, and a
runner's container is created with its registration token.

The panel's GitHub token, and the registration tokens GitHub issues it,
are not logged at any level either. From `debug` on, the panel logs
each request it makes of GitHub: its method, its path and the status
GitHub answered with.
