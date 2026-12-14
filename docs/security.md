# Security

What the panel can do, what it protects, and what it leaves to you.

## The panel is root on the host

The panel manages runners through the host's Docker socket, and whoever
can use that socket can start a container that mounts the host's whole
filesystem: Docker's socket is root on the host. The panel's container
runs as root for the same reason (it would gain nothing by not doing
so).

Unless it is given a password, the panel has **no login**. Whoever can
reach it can create, stop and delete runners, and so, through Docker,
could do anything on the host that the panel's code lets them, and
anything a bug in it might.

So:

- **Keep it on localhost**, as `compose.yaml` does (`127.0.0.1:8080`),
  and reach it from elsewhere through an SSH tunnel:

  ```sh
  ssh -N -L 8080:127.0.0.1:8080 you@runner-host
  ```

  then open <http://localhost:8080> on your own machine.

- **Give it a password**, if anyone else can reach that host, or its
  port: see [The password](#the-password), also for what a password
  does not do.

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

  A runner's log, followed live, is one answer that goes on for as long
  as the log does ([server-sent events](api.md#get-apirunnersidlogsstream)),
  which the proxy must pass on as it comes rather than hold back until
  it ends. Caddy does so by itself. nginx does too, as the panel asks it
  to (`X-Accel-Buffering: no`), unless told to ignore that, in which case
  `proxy_buffering off;` for `/api/` is needed. The panel sends something
  at least every 15 seconds, so any read timeout above that will do. A
  proxy that holds the log back anyway leaves the panel reading it every
  few seconds instead, as it then says.

- **Never publish its port on a public interface** as it is. Without a
  password, that hands the host to whoever finds the port; with one,
  the password still crosses the network for anyone on the way to
  read.

## The password

Set [`GRS_PASSWORD`](configuration.md#grs_password), and the panel asks
for it: the web panel shows a login form in its own place, and the API
answers `401` until a request shows the password is known, by the
cookie of a session opened by logging in, or by the password itself,
sent by a script as a bearer token (see
[api.md](api.md#logging-in)). Left unset, nothing is asked of anyone.

What it does, and what it does not:

- **It guards the whole API.** Every path under `/api` is refused to
  who has not logged in, but for two: `GET /api/health`, which says
  whether the panel is up and reaches Docker, and nothing else, and
  which the image's health check asks with no password to give; and
  `/api/session`, where one logs in. The web panel's own files are
  served to anyone, the login form being among them: they hold the
  panel's code, and nothing of any runner.
- **It is one password, not accounts.** Everyone who uses the panel
  shares it, each of them can do everything, and nothing records who
  did what. To change it, set another and restart the panel, which
  logs everyone out.
- **It crosses the network as it is typed.** The panel speaks plain
  HTTP. On the panel's own host, or through an SSH tunnel, nobody is in
  between. Across a network, whoever can watch the traffic reads the
  password as it is sent, and the session's cookie after it. So a
  password does not make the panel safe to publish by itself: beyond
  localhost, it still belongs behind a tunnel, or behind a proxy that
  serves it over HTTPS. Behind such a proxy, the cookie is marked
  `Secure`, never to be sent over plain HTTP, when the proxy says the
  request came over HTTPS (`X-Forwarded-Proto: https`, which Caddy
  sends on its own, and nginx when told to).
- **Sessions are lost when the panel restarts.** Logging in opens a
  session, which the browser keeps as a cookie that scripts in a page
  cannot read (`HttpOnly`) and that is sent with nothing another site
  causes (`SameSite=Strict`). The panel keeps its sessions in memory,
  as it keeps nothing anywhere else: restarted or upgraded, it has
  everyone log in again. A session also ends a week after it was last
  used, and when **Log out** is chosen.
- **Guessing is slowed, not ruled out.** The panel refuses to start
  with a password shorter than 8 characters. After ten wrong passwords
  within a minute it takes none, right or wrong, until the oldest of
  them is a minute old: some 14,000 guesses a day at most, which a few
  random words, or what a password manager generates, outlast by far,
  and a common password does not. The panel cannot tell who is
  guessing, so while someone guesses, nobody else can log in either;
  those already logged in carry on. Each wrong password is logged by
  the panel as refused.
- **It is in the panel's environment.** Whoever can read the compose
  file, or run `docker inspect` on the panel's container, reads the
  password, though they control the host's Docker already. The panel
  itself never writes it to its logs, at any `RUST_LOG` level, nor a
  wrong guess at it, nor a session's cookie.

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
pages they visit. It is not a login: unless the panel is given
[a password](#the-password), whoever can reach its port can still use
it, by its address. Given one, the same check keeps the pages of other
sites from guessing at it through the browser of someone who can reach
the panel.

## Registration tokens

A runner's registration token is given to the panel once, when the
runner is created, or asked of GitHub by the panel itself when it has
an account there.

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

Unless it is given one, the panel has no GitHub token of any kind, and
cannot act on GitHub on its own: not create tokens, not remove
registrations.

## The panel's GitHub token

The panel can be given a personal access token of GitHub's
([`GRS_GITHUB_TOKEN`](configuration.md#grs_github_token)), with which it
asks GitHub for registration tokens, removes the runners it deletes,
and reads what GitHub says of each. It is optional, and it is the one
lasting secret the panel can hold: weigh what it costs before giving
it.

**What it can do is whatever GitHub lets the token do**, not only what
the panel does with it. GitHub has no permission for runners alone on a
repository, so the least a token needs is still a lot:

| Runners of      | A fine-grained token needs                                                         | A classic token needs |
| --------------- | ---------------------------------------------------------------------------------- | --------------------- |
| a repository    | the repository permission **Administration**: read and write, on that repository   | the `repo` scope      |
| an organization | the organization permission **Self-hosted runners**: read and write                | the `admin:org` scope |

- **Prefer a fine-grained token**, limited to the repositories that have
  runners, or to the organization. For an organization, its resource
  owner must be the organization, whose owners may have to approve it.
- A repository's **Administration** covers its settings, its
  collaborators and deleting it, not only its runners. A classic
  token's `repo` scope covers every repository its owner can reach,
  code included, and `admin:org` every organization its owner
  administers. Whoever gets the token gets that.
- The account the token belongs to must itself be an administrator of
  the repository, or an owner of the organization.
- Give a fine-grained token an expiry, and replace it before then: once
  it expires GitHub refuses it, so a runner given no token is not
  created, finished runners are not replaced, and the panel says why,
  in the form and in its log.

**Whoever can reach the panel can use the token through it.** The panel
has no login: anyone who reaches it can register runners with any
repository or organization the token administers, and have GitHub
forget the ones the panel manages, without a registration token of
their own. A token makes keeping the panel private matter more.

**Where it is kept.** In the panel's environment and its memory, and
nowhere else: the panel writes it to no file, no label and no runner's
container, never answers it through the API, and never writes it to its
logs at any `RUST_LOG` level. But it is in the environment of the
panel's own container, so anyone who can run `docker inspect` on the
host can read it, as they can a runner's registration token: there it
lasts as long as the token does, not an hour. Whoever can do that is
root on the host already. Keep it out of `compose.yaml` if that file is
shared (see [configuration.md](configuration.md#grs_github_token)).

**Where it is sent.** To GitHub's API, at
[`GRS_GITHUB_API`](configuration.md#grs_github_api), over HTTPS, the
API's certificate checked against the image's certificate authorities,
and nowhere else: the panel follows no redirect, and uses the token
only for runners of the GitHub it is told the token is of
([`GRS_GITHUB_URL`](configuration.md#grs_github_url)).

**What the panel asks with it** is only what runners take: a
registration token for a repository or an organization, the list of
its runners, and the removal of one runner. It reads no code, and
changes nothing else.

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
intruder to use. It listens on one port, and talks only to Docker, and
to GitHub's API when it is given a token for it.
