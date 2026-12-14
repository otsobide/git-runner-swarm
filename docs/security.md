# Security

What the panel can do, what it protects, and what it leaves to you.

## The panel is root on the host

The panel manages runners through the host's Docker socket, and whoever
can use that socket can start a container that mounts the host's whole
filesystem: Docker's socket is root on the host. The panel's container
runs as root for the same reason (it would gain nothing by not doing
so).

The panel has **no login**. Whoever can reach it can create, stop and
delete runners, and so, through Docker, could do anything on the host
that the panel's code lets them, and anything a bug in it might.

So:

- **Keep it on localhost**, as `compose.yaml` does (`127.0.0.1:8080`),
  and reach it from elsewhere through an SSH tunnel:

  ```sh
  ssh -N -L 8080:127.0.0.1:8080 you@runner-host
  ```

  then open <http://localhost:8080> on your own machine.

- **Or put it behind a proxy that authenticates**, and serves it over
  HTTPS. With Caddy, for example:

  ```
  runners.example.com {
      basic_auth {
          # caddy hash-password --plaintext '…'
          admin $2a$14$...
      }
      reverse_proxy 127.0.0.1:8080
  }
  ```

  The proxy must cover every path, `/api` included, and the panel must
  be told the name it is reached by, or it refuses what the proxy hands
  it (see [below](#the-names-the-panel-answers-to)):

  ```yaml
      environment:
        GRS_ALLOWED_HOSTS: runners.example.com
  ```

- **Never publish its port on a public interface** without one of the
  two.

## The names the panel answers to

Keeping the panel on localhost keeps other machines out. It does not,
alone, keep out a web page open in a browser on a machine that can
reach the panel. A site can point a name of its own at `127.0.0.1` (DNS
rebinding); to the browser, its page and the panel are then one site,
and the page can ask the panel anything the panel's own page can:
create a runner of the site's own repository, give it the host's
Docker, and run what it likes on the host.

So the panel answers a request only when:

- it is **sent to** a name the panel is served as: `localhost`, a name
  under it, any IP address, or a name listed in
  [`GRS_ALLOWED_HOSTS`](configuration.md#grs_allowed_hosts). A page
  that reached the panel through a name of its site's is refused,
  since the request says that name (its `Host` header), and no site can
  make `localhost` or an address mean anything else;
- it **comes from** no page at all (a script, `curl`), or from a page
  of the panel's own: one served as the name the request is sent to, as
  `localhost`, or as a listed name. A request a page of another site
  sends says that site (its `Origin` header), and is refused.

Anything else is answered `403`, and logged by the panel as refused.

This protects the people who can already reach the panel from the
pages they visit. It is not a login: whoever can reach the panel's port
can still use it, by its address.

## Registration tokens

A runner's registration token is given to the panel once, when the
runner is created.

- The panel does not store it: it passes it to the runner's container,
  and never answers it back through the API, nor writes it to its logs
  at any `RUST_LOG` level.
- The token is in the container's environment, so anyone who can run
  `docker inspect` on the host can read it, until it expires an hour
  after GitHub issued it. Within that hour it could register other
  runners for the same repository or organization.
- The runner's script unsets it before the runner starts, so the jobs a
  runner runs (which inherit its environment) do not see it.

Once registered, a runner authenticates with credentials GitHub gave it,
kept in its container's filesystem (`.runner`, `.credentials`). Deleting
the runner deletes them.

The panel is never given a GitHub token of any kind, and so cannot act
on GitHub on its own: not create tokens, not remove registrations.

## What runners can do

Jobs run inside their runner's container, as the `runner` user, who can
use `sudo` without a password: a job is root **in its container**.
Unless asked, the panel gives runners nothing of the host's: no Docker
socket, no devices, no mounts, no extra privileges, and Docker's default network,
from which they can reach the internet and whatever the host can reach.

A runner created with **This host's Docker** is the largest exception:
its jobs get the host's Docker socket, so
any of them can start a container that mounts the host's filesystem,
and is root on the host. Give it only to runners of repositories where
every workflow, and everyone who can change one, is trusted; never to a
runner of a public repository. The panel shows such runners as using
the host's Docker in their row, and `docker ps --filter
label=git-runner-swarm.engine=host` lists them.

A runner created with **A Docker of its own** gets no socket of the
host's. Its jobs use an engine that runs for them alone, in a second
container beside the runner's, and that is deleted with the runner. It
is **not a sandbox**, and no place for code you do not trust: an engine
needs privileges of the host's to run, so its container is privileged,
and a privileged container can reach the host's devices and kernel. A
job that means to take over the host can, with more work than through
the host's socket, and no less surely. The same rule holds: only for
repositories where every workflow, and everyone who can change one, is
trusted; never for a public repository.

What a Docker of its own does give is distance from the host for jobs
that mean no harm:

- they see and touch none of the host's containers, images and
  volumes, the other runners among them: not by accident, and not
  through an action that lists or prunes what Docker holds;
- what they start, pull and leave is their runner's, and is removed
  with it, where on the host's Docker it stays;
- nothing of the host's is mounted into the runner. The runner's own
  container has no privilege: only its Docker's has.

What it costs: a privileged container and an engine for each such
runner, and no sharing of images, with the host or between runners:
each pulls its own, and loses them when it is deleted. Prefer
**One job** runners with it, so that no job finds what another left in
the engine either. `docker ps --filter
label=git-runner-swarm.engine=own` lists the runners that have one, and
`docker ps --filter label=git-runner-swarm.engine-of` their engines.

A runner in its engine's network shares that network with every
container its jobs start with a published port or on the engine's host
network: a service one job leaves running on a persistent runner is
reachable by the next.

A runner created with **Give its jobs this host's GPUs** gets the GPUs'
device files, and joins the groups owning them (`video` and `render`,
on most hosts). That is far less than Docker, but not nothing: its jobs
reach the GPU's kernel driver directly, whose flaws are the host's; they
share the GPUs, and their memory, with the host and every other runner
given them, so one job can starve the rest; and with `video`, they can
open the host's display devices too. Give the GPUs to runners that need
them, and label those runners (`gpu`) so only the workflows that need
them pick them. `docker ps --filter label=git-runner-swarm.gpu=host`
lists them.

A persistent runner keeps its container from job to job: what one job
leaves (files, installed tools, a process left running) is there for the
next, whichever workflow or repository it comes from. An ephemeral
runner takes one job only, so no job runs where another ran.

## Public repositories

A self-hosted runner of a public repository runs code from pull
requests, and anyone can open one from a fork. GitHub advises using
self-hosted runners only with private repositories. If you use one
with a public repository anyway:

- under the repository's **Settings › Actions › General**, require
  approval for workflows from all outside contributors;
- prefer ephemeral runners;
- keep workflows triggered by `pull_request` off self-hosted runners, or
  run them only for branches of the repository itself.

## The panel's image

The panel's image is distroless: the server's binary, the web panel's
files and the C runtime, with no shell or package manager for an
intruder to use. It listens on one port, and talks only to Docker.
