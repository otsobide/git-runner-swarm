# The API

Everything the web panel does, it does through a JSON API under `/api`,
which scripts can use too. It has no authentication, like the panel
itself: see [security.md](security.md) before exposing it.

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
| `POST /api/images/{key}/pull`  | Has an image pulled, or pulled again.            | `202`, an image  |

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
  "created_at": 1794219413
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
| `host_docker`| boolean         | Whether its jobs are given the host's Docker.                                                       |
| `host_gpu`   | boolean         | Whether its jobs are given the host's GPUs.                                                         |
| `image`      | string          | The image its container runs.                                                                       |
| `status`     | string          | Its container's state: `created`, `running`, `restarting`, `paused`, `exited` or `dead`.            |
| `exit_code`  | number or null  | What its container last exited with, while `exited`, `restarting` or `dead`; `null` otherwise.      |
| `registration_failed` | boolean | Whether it last exited because it could not register (an `exit_code` of `78`).                      |
| `created_at` | number          | When it was created, in seconds since the Unix epoch.                                               |

The status is Docker's, not GitHub's: `running` means the container
runs, not that GitHub sees the runner online. An `exited` runner with
an `exit_code` other than `0` failed; the web panel shows it as
*Failed*, or as *Could not register* when `registration_failed` says
so: its token expired or is another repository's, or GitHub could not
be reached. Such a runner is stopped rather than restarted; starting it
tries to register it again.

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
`exited`, with `registration_failed`.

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
    "created_at": 1794219413
  }
]
```

## `POST /api/runners`

Creates a runner and starts it, pulling its image first if Docker does
not have it (the first pull of GitHub's image takes a while: it is over
2 GB unpacked). The answer comes once the container has started; registering
with GitHub happens in the container, after that.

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
| `token`     | yes      | The registration token GitHub shows for that repository or organization.                      |
| `labels`    | no       | Extra labels: each 1–100 letters, digits, `-`, `_` or `.`. Empty ones are dropped.              |
| `lifecycle` | no       | `persistent` (the default) or `ephemeral`.                                                     |
| `cpus`      | no       | The most CPUs it may use: a number or a string, from `0.01` to `1024`, to a thousandth.        |
| `memory`    | no       | The most memory it may use: `512m`, `4g`, `1.5g` (`k`, `m`, `g`, `t`, or bytes); at least 6 MiB. |
| `host_docker` | no     | `true` to give its jobs the host's Docker (see [security.md](security.md)); `false` by default. |
| `host_gpu`  | no       | `true` to give its jobs the host's GPUs (see [`GRS_RUNNER_GPUS`](configuration.md#grs_runner_gpus)); `false` by default. |
| `image`     | no       | The `key` of an image from `GET /api/images`; the forge's default if left out or empty.        |
| `forge`     | no       | `github` (the default).                                                                        |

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
or stopping a stopped one, is not an error.

## `DELETE /api/runners/{id}`

Removes the runner's container, stopping it first if it runs, and
answers `204 No Content`. GitHub keeps listing the runner, offline,
until it drops it or it is removed under the repository's or
organization's **Settings › Actions › Runners**.

## `GET /api/runners/{id}/logs`

The latest lines the runner's container wrote, oldest first: the runner
registering and connecting, and the jobs it runs. `lines` says how many,
from 1 to 5000, 200 unless given. Each line says which output it was
written to.

```sh
curl 'http://localhost:8080/api/runners/9cf4fc44-2ce1-4c75-a246-5c95f620ded3/logs?lines=3'
```

```json
{
  "lines": [
    {"stream": "stdout", "text": "√ Connected to GitHub"},
    {"stream": "stdout", "text": "Current runner version: '2.338.2'"},
    {"stream": "stdout", "text": "2026-11-10 07:07:20Z: Listening for Jobs"}
  ]
}
```

Lines written to both outputs within the same instant may come in
either order: Docker logs each output on its own.

## Errors

Every failure is answered with a status and a body saying why:

```json
{"error": "invalid URL: it names no owner or repository", "field": "URL"}
```

`field` is there when a single value is to blame, named as the domain
names it: `URL`, `owner` or `repository` (a part of the URL), `runner
name`, `registration token`, `label`, `lifecycle`, `CPU limit`,
`memory limit`, `image`, `forge`, `scope`, `status` or `lines`.

| Status | When                                                                                        |
| ------ | ------------------------------------------------------------------------------------------- |
| `400`  | The body or the query is not what the endpoint takes: not JSON, or a missing or unknown field. |
| `403`  | The request was sent to a name the panel is not served as, or by a page of another site.    |
| `404`  | No runner has that id, no image has that key, or no endpoint has that path.                 |
| `409`  | Another runner already has that name for that URL.                                          |
| `422`  | A value is invalid, or names an image that does not exist or serves another forge.         |
| `502`  | Docker refused: the image could not be pulled, or the container not created or started.     |
| `503`  | Docker cannot be reached.                                                                   |

Some answers, as the server gives them:

```
400  {"error": "Failed to deserialize the JSON body into the target type: colour: unknown field `colour`, expected one of `forge`, `url`, `name`, `token`, `labels`, `lifecycle`, `image` at line 1 column 63"}
403  {"error": "this panel is not served as `runners.example.com`; to reach it by that name, list the name in GRS_ALLOWED_HOSTS"}
404  {"error": "there is no runner 00000000-0000-4000-8000-000000000000"}
409  {"error": "a runner named GPU-1 already serves https://github.com/lumen-labs/inference", "field": "runner name"}
422  {"error": "invalid URL: it names no owner or repository", "field": "URL"}
422  {"error": "invalid runner name: ` ` is not allowed; only letters, digits, `-`, `_` and `.` are", "field": "runner name"}
422  {"error": "there is no runner image `gitea`", "field": "image"}
422  {"error": "invalid status: `asleep` is not a runner status", "field": "status"}
```

Paths under `/api` that name no endpoint are answered in JSON too
(`{"error": "there is no such endpoint"}`, `404`), never with the web
panel's page.
