# The API

Everything the web panel does, it does through a JSON API under `/api`,
which scripts can use too. Like the panel itself, it asks for a
password only when the panel is given one: see
[Logging in](#logging-in), and [security.md](security.md) before
exposing it.

Bodies are JSON (`Content-Type: application/json`). Unknown fields, in
a body or a query, are refused rather than ignored, so a typo fails
loudly.

A request is answered only when it is sent to a name the panel is
served as: `localhost`, an IP address, or a name listed in
[`GRS_ALLOWED_HOSTS`](configuration.md#grs_allowed_hosts). A script
using the panel's address, as the examples here do, needs nothing more.

| Method and path                | What it does                                     | Success          |
| ------------------------------ | ------------------------------------------------ | ---------------- |
| `GET /api/health`              | Whether the panel is up, and reaches Docker.     | `200`            |
| `GET /api/images`              | The images runners can be created from.          | `200`            |
| `GET /api/runners`             | The runners, optionally filtered.                | `200`            |
| `POST /api/runners`            | Creates a runner and starts it.                  | `201`, a runner  |
| `GET /api/runners/{id}`        | One runner.                                      | `200`, a runner  |
| `POST /api/runners/{id}/start` | Starts a runner.                                 | `200`, a runner  |
| `POST /api/runners/{id}/stop`  | Stops a runner.                                  | `200`, a runner  |
| `DELETE /api/runners/{id}`     | Deletes a runner.                                | `204`, no body   |
| `GET /api/runners/{id}/logs`   | The latest lines a runner logged.                | `200`            |
| `GET /api/session`             | Whether a password is asked for, and was given.  | `200`            |
| `POST /api/session`            | Logs in, and sets the session's cookie.          | `204`, no body   |
| `DELETE /api/session`          | Logs out.                                        | `204`, no body   |
| `GET /api/forges`              | Whether the panel has an account on GitHub.      | `200`            |
| `POST /api/images/{key}/pull`  | Has an image pulled, or pulled again.            | `202`, an image  |
| `GET /api/runners/{id}/logs/stream` | A runner's log as it is written, as events. | `200`, events    |
| `GET /api/runners/{id}/logs/download` | A runner's whole log, as a file.         | `200`, text      |

## Logging in

A panel given no password asks nothing of a request, and this section
can be skipped. A panel given one
([`GRS_PASSWORD`](configuration.md#grs_password)) answers `401` to every
request under `/api`, whatever its path, unless the request shows the
password is known:

```json
{"error": "this panel asks for its password: log in, or send it as `Authorization: Bearer`"}
```

Two endpoints are answered to anyone: `GET /api/health`, and
`/api/session`.

**A script** sends the password with each request, as a bearer token,
and needs nothing else:

```sh
curl -H "Authorization: Bearer $GRS_PASSWORD" http://localhost:8080/api/runners
```

**A browser** logs in once, as the web panel's form does, and is given
a session to carry:

```sh
curl -i -X POST http://localhost:8080/api/session \
  -H 'Content-Type: application/json' \
  -d '{"password": "<the password>"}'
```

```
HTTP/1.1 204 No Content
set-cookie: grs_session_8080=3f6c…e9a1; HttpOnly; SameSite=Strict; Path=/; Max-Age=604800
```

The cookie names the session, and a request that carries it is answered
as one from someone logged in.

- It is named for the port the panel is reached on (`grs_session`
  alone when the address says none). A browser keeps one set of cookies
  for a host, whatever the port, and two panels on one host, behind two
  SSH tunnels for one, would otherwise take each other's.
- It is also `Secure` when a proxy says the request came over HTTPS,
  with `X-Forwarded-Proto: https`.
- The session ends a week after it was last used. While it is used, the
  cookie is sent again once a day, with a week ahead of it.
- Sessions are kept in memory: restarting the panel ends them all, and
  a browser's requests are `401` again until it logs in.

`GET /api/session` says whether a panel asks for a password, and
whether the request is let in. It is what the web panel asks first, to
know whether to show its login form:

```json
{"login": true, "authenticated": false}
```

| Field           | Type    | What it is                                                                                                   |
| --------------- | ------- | ------------------------------------------------------------------------------------------------------------ |
| `login`         | boolean | Whether the panel asks for a password.                                                                       |
| `authenticated` | boolean | Whether this request may use the rest of the API: it carries a session's cookie or the password, or the panel asks for none. |

`POST /api/session` takes `{"password": "…"}` and nothing else. It
answers `204` with the cookie; `401`, and no cookie, when the password
is wrong; and `204` with no cookie when the panel asks for no password,
whatever it is sent.

`DELETE /api/session` ends the session the request's cookie names,
clears the cookie, and answers `204`, logged in or not.

After ten wrong passwords within a minute, from the form and from
scripts together, the panel takes no password, right or wrong, until
the oldest of them is a minute old. It answers `429` meanwhile, with the
seconds left in `Retry-After`. Requests carrying a session's cookie are
answered all the while.

## A runner

```json
{
  "id": "9cf4fc44-2ce1-4c75-a246-5c95f620ded3",
  "forge": "github",
  "url": "https://github.com/lumen-labs/inference",
  "owner": "lumen-labs",
  "repository": "inference",
  "scope": "repository",
  "name": "gpu-1",
  "labels": ["gpu", "cuda"],
  "lifecycle": "persistent",
  "cpus": "2",
  "memory": "8g",
  "host_docker": false,
  "host_gpu": false,
  "image": "ghcr.io/actions/actions-runner:latest",
  "status": "running",
  "exit_code": null,
  "registration_failed": false,
  "created_at": 1794219413,
  "busy": true,
  "job": "train (3.12)",
  "replace": false,
  "github": {"status": "online", "busy": true},
  "docker": "none"
}
```

| Field        | Type            | What it is                                                                                          |
| ------------ | --------------- | --------------------------------------------------------------------------------------------------- |
| `id`         | string (UUID)   | The runner's id; its container is `git-runner-swarm-<id>`.                                           |
| `forge`      | string          | `github`.                                                                                           |
| `url`        | string          | What it serves, normalized: no trailing `/` or `.git`.                                              |
| `owner`      | string          | The organization (or user) in the URL.                                                              |
| `repository` | string or null  | The repository, or `null` for a runner of every repository of the owner.                           |
| `scope`      | string          | `repository` or `owner`.                                                                            |
| `name`       | string          | What GitHub lists it as.                                                                            |
| `labels`     | array of string | Its extra labels, beyond the ones GitHub gives every runner.                                        |
| `lifecycle`  | string          | `persistent` (job after job) or `ephemeral` (one job).                                              |
| `cpus`       | string or null  | The most CPUs it may use, `1.5`; `null` for no limit.                                               |
| `memory`     | string or null  | The most memory it may use, in the largest whole unit, `4g` or `1536m`; `null` for no limit.        |
| `host_docker`| boolean         | Whether its jobs are given the host's Docker: `true` exactly when `docker` is `host`. Kept for what read it before `docker` was answered. |
| `host_gpu`   | boolean         | Whether its jobs are given the host's GPUs.                                                         |
| `image`      | string          | The image its container runs.                                                                       |
| `status`     | string          | Its container's state: `created`, `running`, `restarting`, `paused`, `exited` or `dead`.            |
| `exit_code`  | number or null  | What its container last exited with, while `exited`, `restarting` or `dead`; `null` otherwise.      |
| `registration_failed` | boolean | Whether it last exited because it could not register (an `exit_code` of `78`).                      |
| `created_at` | number          | When it was created, in seconds since the Unix epoch.                                               |
| `busy`       | boolean         | Whether it is running a job, as far as the panel can tell.                                          |
| `job`        | string or null  | The name its workflow gives the job it is running; `null` when it runs none, or when its name cannot be told. |
| `replace`    | boolean         | Whether it is replaced by a new runner once it has finished its job.                                |
| `github`     | object or null  | What GitHub says of it; `null` when the panel has no account on GitHub, or could not ask it.        |
| `docker`     | string          | Which Docker its jobs are given: `none`, `host` for the host's, or `own` for one of the runner's own, in a container beside it (`git-runner-swarm-<id>-docker`). |

`github` holds:

| Field    | Type    | What it is                                                                                              |
| -------- | ------- | ------------------------------------------------------------------------------------------------------- |
| `status` | string  | `online` (connected to GitHub), `offline` (registered, not connected) or `unregistered` (not listed).   |
| `busy`   | boolean | Whether GitHub has it running a job.                                                                    |

A runner is `unregistered` before it has registered, when it could
not, and once GitHub has removed it, as it removes a runner taking one
job after that job. What GitHub says is at most 30 seconds old: the
panel asks GitHub once for all the runners of a repository or an
organization, and again when that long has passed, or sooner after it
has changed one of them itself. A GitHub that cannot be asked fails no
request: `github` is then `null`, and the panel's log says why.

The status is Docker's, not GitHub's: `running` means the container
runs, not that GitHub sees the runner online, which is what `github`
says, on a panel with an account there. An `exited` runner with
an `exit_code` other than `0` failed; the web panel shows it as
*Failed*, or as *Could not register* when `registration_failed` says
so: its token expired or is another repository's, or GitHub could not
be reached. Such a runner is stopped rather than restarted; starting it
tries to register it again.

Whether a runner is busy, and with which job, is the runner's own word,
not GitHub's, which the panel is given nothing to ask with. GitHub's
runner logs a line when it takes a job (`Running job: train (3.12)`) and
another when the job is done, and `busy` and `job` are what the last of
them says, each time a runner is answered. Only a `running` runner is
busy. A name of more than 255 characters is cut short, ending in `…`.

A runner can be `busy` with a `job` of `null`: it is seen at work, and
the line that named its job is out of sight. With GitHub's image that
is most of a job's time: the image has its runners print their
diagnostic log among their own lines, thousands of lines to a job. A
runner is known to be at a job by them, and its job is named only in
the first moments after it takes it.

`busy` is `false` for a runner that runs no job, and also for one that
could not be told to run one:

- its log could not be read;
- nothing in its last 5000 lines tells either way;
- it runs an image whose runner does not log as GitHub's does.

And what is answered may be a moment out of date. A runner killed in
the middle of a job (by a host that lost power, for one; not a runner
stopped, which says so) and started again is answered as at that job
until it listens for jobs again, a few seconds later.

## `GET /api/health`

```sh
curl http://localhost:8080/api/health
```

```json
{"status":"ok"}
```

It asks Docker before it answers, as a panel that cannot reach Docker
serves but manages nothing: then it answers `503`, with why.

```json
{"error": "the container engine cannot be reached: ..."}
```

The panel's image checks itself with it, so `docker ps` shows the panel
as `healthy` or `unhealthy`.

## `GET /api/images`

```json
[
  {
    "key": "github-official",
    "forge": "github",
    "image": "ghcr.io/actions/actions-runner:latest",
    "description": "GitHub's official runner image: the Actions runner on Ubuntu, and nothing else",
    "present": true,
    "pull": null
  }
]
```

`key` is what `POST /api/runners` takes as `image`; `image` is what is
pulled, as `GRS_GITHUB_IMAGE` configures it. Each forge's default image
comes first.

| Field     | Type           | What it is                                                                                              |
| --------- | -------------- | ------------------------------------------------------------------------------------------------------- |
| `present` | boolean        | Whether Docker has the image: a runner is then created from it without a pull.                          |
| `pull`    | object or null | The pull last asked for of it with [`POST /api/images/{key}/pull`](#post-apiimageskeypull), under way or failed; `null` when it ended well, or none was asked for. |

A pull under way says how far along it is:

```json
{"status": "pulling", "progress": 42}
```

`progress` is in hundredths, 0 to 100, and never goes backwards. It is
the share of the image's layers that are downloaded and extracted, each
layer counting the same whatever its size, so it does not advance
evenly. It is `null` until Docker starts on a layer, and all through the
pull of an image that turns out to be up to date.

A pull that failed says why, with Docker's reason, until the image is
pulled again:

```json
{"status": "failed", "error": "the image ghcr.io/actions/actions-runner:latest could not be pulled: ..."}
```

The panel keeps its pulls in memory, and nowhere else: a panel started
again has forgotten them, and answers `null`, with `present` as Docker
then has the image. The pull `POST /api/runners` makes itself, of an
image Docker lacks, is not shown here.

Whether an image is there is asked of Docker each time, so the list is
answered `503` when Docker cannot be reached.

## `POST /api/images/{key}/pull`

Has Docker pull an image, whether or not Docker has it, and answers at
once, `202 Accepted`, with the image as `GET /api/images` answers it,
its pull under way. The pull goes on in the panel after the answer,
whatever becomes of whoever asked for it: `GET /api/images` says how far
along it is, and how it ended.

```sh
curl -X POST http://localhost:8080/api/images/github-official/pull
```

```json
{
  "key": "github-official",
  "forge": "github",
  "image": "ghcr.io/actions/actions-runner:latest",
  "description": "GitHub's official runner image: the Actions runner on Ubuntu, and nothing else",
  "present": false,
  "pull": {"status": "pulling", "progress": null}
}
```

- Pulling an image Docker has **updates** it: Docker asks the registry
  what the image's tag names by now, and fetches what it lacks of it.
  Runners already created keep the image they were created from; those
  created afterwards run the new one.
- An image is pulled once at a time: asked for while it is being
  pulled, the answer is that pull, as far along as it is, and no second
  one is started.
- A `key` that is no image's is answered `404`.

The web panel pulls an image Docker lacks this way before it creates a
runner from it, so that no request lasts the minutes a pull takes. A
script need not: `POST /api/runners` pulls what is missing.

## `GET /api/runners`

Every runner, newest first (and by name among runners created at the
same second). Query parameters narrow the list; each is optional, an
empty one is ignored, and runners must match all that are given.

A persistent runner found being restarted after it could not register
is stopped before the list is answered, and listed as it then is:
`exited`, with `registration_failed`. The panel stops such runners on
its own as well, every ten seconds, whether or not anything lists them.

Each `running` runner listed has the end of its log read for `busy`
and `job`: its last 200 lines, and more (1000, then 5000) only when
those do not tell. They are read at once, and a log that cannot be read
leaves the runner listed, not busy, rather than fail the list.

| Parameter    | Matches runners…                                                   |
| ------------ | ------------------------------------------------------------------ |
| `forge`      | of this forge: `github`                                            |
| `owner`      | of this owner, ignoring case                                       |
| `repository` | of a repository by this name, ignoring case                        |
| `scope`      | of this kind of scope: `owner` or `repository`                     |
| `status`     | in this status: `created`, `running`, `restarting`, `paused`, `exited`, `dead` |
| `label`      | with this extra label, ignoring case                               |
| `q`          | whose name or URL contains this text, ignoring case                |

```sh
curl 'http://localhost:8080/api/runners?owner=lumen-labs&label=gpu'
```

```json
[
  {
    "id": "9cf4fc44-2ce1-4c75-a246-5c95f620ded3",
    "forge": "github",
    "url": "https://github.com/lumen-labs/inference",
    "owner": "lumen-labs",
    "repository": "inference",
    "scope": "repository",
    "name": "gpu-1",
    "labels": ["gpu", "cuda"],
    "lifecycle": "persistent",
    "cpus": "2",
    "memory": "8g",
    "host_docker": false,
    "host_gpu": false,
    "image": "ghcr.io/actions/actions-runner:latest",
    "status": "running",
    "exit_code": null,
    "registration_failed": false,
    "created_at": 1794219413,
    "busy": true,
    "job": "train (3.12)",
    "replace": false,
    "github": {"status": "online", "busy": true},
    "docker": "none"
  }
]
```

## `POST /api/runners`

Creates a runner and starts it, pulling its image first if Docker does
not have it (the first pull of GitHub's image takes a while: it is over
2 GB unpacked). The answer comes once the container has started; registering
with GitHub happens in the container, after that. For a runner given a
Docker of its own, that Docker's container is created and started
first, its image pulled if it is missing too.

That pull is made within the request, and is dropped with it: where
something between the script and the panel stops waiting after a while,
a proxy for one, have the image pulled first with
[`POST /api/images/{key}/pull`](#post-apiimageskeypull). If the image is
being pulled already, the runner waits for that pull, rather than start
another beside it.

| Field       | Required | What it is                                                                                     |
| ----------- | -------- | ---------------------------------------------------------------------------------------------- |
| `url`       | yes      | A repository's URL, or an organization's for a runner of all its repositories.                 |
| `name`      | yes      | 1–64 letters, digits, `-`, `_` or `.`; unique, ignoring case, among the runners of that URL.   |
| `token`     | without an account | The registration token GitHub shows for that repository or organization. Left out or empty, the panel asks GitHub for one. |
| `labels`    | no       | Extra labels: each 1–100 letters, digits, `-`, `_` or `.`. Empty ones are dropped.              |
| `lifecycle` | no       | `persistent` (the default) or `ephemeral`.                                                     |
| `cpus`      | no       | The most CPUs it may use: a number or a string, from `0.01` to `1024`, to a thousandth.        |
| `memory`    | no       | The most memory it may use: `512m`, `4g`, `1.5g` (`k`, `m`, `g`, `t`, or bytes); at least 6 MiB. |
| `host_docker` | no     | `true` for `docker: "host"`, as it was asked before there was a choice; still taken. Given with `docker`, the two must agree. |
| `host_gpu`  | no       | `true` to give its jobs the host's GPUs (see [`GRS_RUNNER_GPUS`](configuration.md#grs_runner_gpus)); `false` by default. |
| `image`     | no       | The `key` of an image from `GET /api/images`; the forge's default if left out or empty.        |
| `forge`     | no       | `github` (the default).                                                                        |
| `replace`   | no       | `true` to have a new runner replace it after each job; `false` by default. Only for an `ephemeral` runner, on a panel with an account on GitHub. |
| `docker`    | no       | Which Docker its jobs are given: `none` (the default), `own` for one of the runner's own, or `host` for the host's. See [usage.md](usage.md#docker-in-jobs) for what each allows, and [security.md](security.md#what-runners-can-do) before giving either. |

A panel given a GitHub token
([`GRS_GITHUB_TOKEN`](configuration.md#grs_github_token)) has an
account on GitHub, and asks it for a runner's token when none is
given; `GET /api/forges` says whether it has one. Without an account, a
runner without a token is refused with `422`, naming the
`registration token`. A token given is used as it is, account or not.

A runner created with `replace` is replaced once it has finished its
job, exited with `0`: the panel creates another of the same definition,
with a new `id` and a token it asks GitHub for, and removes the
finished one. It looks for such runners every ten seconds, whether or
not anything asks the API. A runner that failed, or could not register,
is left as it is. Deleting the runner ends it.

The URL may end in `/` or `.git`, so one copied from a repository's page
or a clone command works as it is. Spaces around the name and the labels
are ignored.

```sh
curl -X POST http://localhost:8080/api/runners \
  -H 'Content-Type: application/json' \
  -d '{
        "url": "https://github.com/lumen-labs/inference",
        "name": "gpu-1",
        "token": "<registration token>",
        "labels": ["gpu", "cuda"],
        "cpus": 2,
        "memory": "8g"
      }'
```

The answer is `201 Created` with the runner, as above. The token is
never part of any answer.

Runners are created one at a time: of two asked for at once under one
name for one URL, the second waits for the first and is answered `409`.

## `GET /api/runners/{id}`

The runner, or `404` if there is none with that id.

## `POST /api/runners/{id}/start` and `/stop`

Start or stop the runner's container, and answer the runner as it is
afterwards. Stopping gives the runner `GRS_STOP_TIMEOUT` seconds (30 by
default) to stop cleanly before it is killed. Starting a running runner,
or stopping a stopped one, is not an error. A Docker of the runner's
own is started before it, and stopped after it.

Stopping a runner cancels the job it is running, and the API does not
ask: the web panel does, having read `busy`. A script that should not
cancel a job checks `busy` first, knowing it may have changed since.

## `DELETE /api/runners/{id}`

Removes the runner's container, stopping it first if it runs, and
answers `204 No Content`. A Docker of the runner's own is removed with
it: its container, and the volumes the two shared.

With an account on GitHub, the panel then has GitHub forget the runner.
If GitHub cannot be told (out of reach, or its token refused), the
runner is deleted all the same, and the panel's log says so. Without an
account, GitHub keeps listing the runner, offline, until it drops it or
it is removed under the repository's or organization's **Settings ›
Actions › Runners**.

Deleting a runner cancels the job it is running, as stopping it does,
and no more asks first.

## `GET /api/runners/{id}/logs`

The latest lines the runner's container wrote, oldest first: the runner
registering and connecting, and the jobs it runs. `lines` says how many,
from 1 to 5000, 200 unless given. Each line says which output it was
written to, and when Docker logged it: `time`, in UTC to the
millisecond, or `null` when the panel's runtime does not say (with
`GRS_RUNTIME=memory`, which logs nothing anyway). The text is the
runner's alone, as it wrote it.

```sh
curl 'http://localhost:8080/api/runners/9cf4fc44-2ce1-4c75-a246-5c95f620ded3/logs?lines=3'
```

```json
{
  "lines": [
    {"stream": "stdout", "text": "√ Connected to GitHub", "time": "2026-11-10T07:07:15.884Z"},
    {"stream": "stdout", "text": "Current runner version: '2.338.2'", "time": "2026-11-10T07:07:20.315Z"},
    {"stream": "stdout", "text": "2026-11-10 07:07:20Z: Listening for Jobs", "time": "2026-11-10T07:07:20.318Z"}
  ]
}
```

Lines written to both outputs within the same instant may come in
either order: Docker logs each output on its own. A line longer than
16 KiB, which Docker logs in parts, is answered whole, up to a megabyte.

## `GET /api/runners/{id}/logs/stream`

The runner's log as it is written, as [server-sent
events](https://html.spec.whatwg.org/multipage/server-sent-events.html)
(`text/event-stream`): its latest lines, as many as `lines` says (as
above), then each line as the runner writes it, for as long as it runs.
A browser reads it with `new EventSource(url)`; a shell, with `curl -N`.

```sh
curl -N 'http://localhost:8080/api/runners/9cf4fc44-2ce1-4c75-a246-5c95f620ded3/logs/stream?lines=1'
```

```
event: ready
retry: 2000
data: {}

event: line
id: 2026-11-10T07:07:20.318204711Z
data: {"stream":"stdout","text":"2026-11-10 07:07:20Z: Listening for Jobs","time":"2026-11-10T07:07:20.318Z"}

: keep-alive

event: end
data: {"reason":"stopped"}
```

| Event   | When                                                                    | Data                                    |
| ------- | ----------------------------------------------------------------------- | --------------------------------------- |
| `ready` | At once, before any line: the log comes through.                        | `{}`                                    |
| `line`  | For each line, oldest first.                                            | The line, as `/logs` answers one.       |
| `end`   | When the runner stops; for a stopped runner, after its latest lines. Nothing comes after it. | `{"reason": "stopped"}` |

Whenever 15 seconds pass without an event, a comment (`: keep-alive`)
is sent, so that nothing between the panel and its client takes the
connection for idle.

Each line's `id` says where a client that has it got to: when Docker
logged it, to the nanosecond, followed by `/2`, `/3`… for the second
and third line logged within one nanosecond. A line Docker gave no time
has no `id`. Given where it got to, in `after` or in the `Last-Event-ID`
header, which a browser's `EventSource` sends by itself when it makes a
dropped connection again (and which wins over `after`), a client is
given the lines after it alone: of those logged meanwhile, the latest
`lines`. So a client whose connection dropped, or that follows a runner
again once it has been started again, is given no line twice.

The stream ends with `end` when the runner stops. It ends without it
when the connection drops, when Docker's log cannot be read further, or
when the panel is stopped: then follow again, from the last `id`.

| Parameter | What it is                                                                |
| --------- | ------------------------------------------------------------------------- |
| `lines`   | How many of the latest lines to begin with: 1 to 5000, 200 unless given.  |
| `after`   | Where the client got to, the `id` of the last line it has.                |

A runner that is not there is answered `404`, in JSON, as anywhere
else, and a `lines` or `after` that cannot be read `422`.

## `GET /api/runners/{id}/logs/download`

Every line Docker keeps of the runner's log, oldest first, as a file:
`text/plain; charset=utf-8`, saved as `<runner name>.log`
(`Content-Disposition: attachment`). Each line comes after when it was
logged and a space, as `docker logs --timestamps` writes them:

```
2026-11-10T07:07:15.884014577Z √ Connected to GitHub
2026-11-10T07:07:20.315867202Z Current runner version: '2.338.2'
2026-11-10T07:07:20.318204711Z 2026-11-10 07:07:20Z: Listening for Jobs
```

It is sent as it is read, however long the log, which the panel never
holds whole. Should Docker's log fail to be read part way, the answer
is cut short, so the download fails rather than look complete.

## `GET /api/forges`

The forges runners can be made for, and whether the panel has an
account on each: whether a runner can be created without a token, and
replaced after each job.

```json
[{"forge": "github", "account": true}]
```

## Errors

Every failure is answered with a status and a body saying why:

```json
{"error": "invalid URL: it names no owner or repository", "field": "URL"}
```

`field` is there when a single value is to blame, named as the domain
names it: `URL`, `owner` or `repository` (a part of the URL), `runner
name`, `registration token`, `label`, `lifecycle`, `CPU limit`,
`memory limit`, `image`, `forge`, `scope`, `status`, `lines`, `after`,
`replacement` or `engine access` (what `docker` asks for).

| Status | When                                                                                        |
| ------ | ------------------------------------------------------------------------------------------- |
| `400`  | The body or the query is not what the endpoint takes: not JSON, a missing or unknown field, or `docker` and `host_docker` that do not say the same. |
| `401`  | The panel asks for a password, and the request carries no session's cookie and no password, or a wrong password. |
| `403`  | The request was sent to a name the panel is not served as, or by a page of another site.    |
| `404`  | No runner has that id, no image has that key, or no endpoint has that path.                 |
| `409`  | Another runner already has that name for that URL.                                          |
| `422`  | A value is invalid, or names an image that does not exist or serves another forge; a token is needed and the panel has no account; a runner cannot be replaced; GitHub does not know the URL. |
| `429`  | Too many wrong passwords were given lately; `Retry-After` says how many seconds until one is taken again. |
| `502`  | Docker refused: the image could not be pulled, or the container not created or started, or the runner not given a Docker of its own. Or GitHub issued no token: it refused the panel's, failed, or could not be reached. |
| `503`  | Docker cannot be reached.                                                                   |

Some answers, as the server gives them:

```
400  {"error": "Failed to deserialize the JSON body into the target type: colour: unknown field `colour`, expected one of `forge`, `url`, `name`, `token`, `labels`, `lifecycle`, `image` at line 1 column 63"}
400  {"error": "`docker` is `own` and `host_docker` is `true`, which do not say the same: leave `host_docker` out, or have it agree"}
401  {"error": "this panel asks for its password: log in, or send it as `Authorization: Bearer`"}
401  {"error": "that is not the panel's password"}
403  {"error": "this panel is not served as `runners.example.com`; to reach it by that name, list the name in GRS_ALLOWED_HOSTS"}
404  {"error": "there is no runner 00000000-0000-4000-8000-000000000000"}
409  {"error": "a runner named GPU-1 already serves https://github.com/lumen-labs/inference", "field": "runner name"}
422  {"error": "invalid URL: it names no owner or repository", "field": "URL"}
422  {"error": "invalid runner name: ` ` is not allowed; only letters, digits, `-`, `_` and `.` are", "field": "runner name"}
422  {"error": "there is no runner image `gitea`", "field": "image"}
422  {"error": "invalid status: `asleep` is not a runner status", "field": "status"}
422  {"error": "a registration token is needed: the panel has no account on github at https://github.com to ask for one", "field": "registration token"}
422  {"error": "only a runner that takes one job can be replaced after each: one that takes job after job is never done", "field": "replacement"}
422  {"error": "https://github.com/lumen-labs/inference was not found with the panel's token: GitHub knows no such repository, or does not let the token see its runners; ...", "field": "URL"}
422  {"error": "invalid engine access: `podman` is not none, host or own", "field": "engine access"}
429  {"error": "too many wrong passwords; none is taken for the next 42 seconds"}
502  {"error": "the panel's token was refused: GitHub does not know it (\"Bad credentials\"), so the token in GRS_GITHUB_TOKEN is mistyped, has expired or was revoked; ..."}
```

Paths under `/api` that name no endpoint are answered in JSON too
(`{"error": "there is no such endpoint"}`, `404`), never with the web
panel's page.
