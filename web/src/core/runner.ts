/**
 * Runners as the panel shows them: the API's types, and what a person
 * looking at a runner needs to know of it, worked out from them.
 */

export type Forge = 'github'
export type RunnerStatus = 'created' | 'running' | 'restarting' | 'paused' | 'exited' | 'dead'
export type ScopeKind = 'owner' | 'repository'
export type Lifecycle = 'persistent' | 'ephemeral'
/** Which Docker a runner's jobs are given: none, one of the runner's own, or the host's. */
export type DockerAccess = 'none' | 'own' | 'host'

/** A runner, as the API answers it. */
export interface Runner {
  id: string
  forge: Forge
  /** The URL the runner registers with. */
  url: string
  owner: string
  repository: string | null
  scope: ScopeKind
  name: string
  labels: string[]
  lifecycle: Lifecycle
  /** The most CPUs it may use, `1.5`; `null` for no limit. */
  cpus: string | null
  /** The most memory it may use, as Docker writes sizes, `4g`; `null` for no limit. */
  memory: string | null
  /** Whether its jobs are given the host's Docker: what `docker` says, as the API said it first. */
  host_docker: boolean
  /** Whether its jobs are given the host's GPUs. */
  host_gpu: boolean
  image: string
  status: RunnerStatus
  exit_code: number | null
  /**
   * Whether it last exited because it could not register: its token was
   * refused, or GitHub could not be reached. It is then stopped, not
   * restarted.
   */
  registration_failed: boolean
  /** Seconds since the Unix epoch. */
  created_at: number
  /**
   * Whether it is running a job, as far as its log tells: `false` when
   * it runs none, and when that cannot be told.
   */
  busy: boolean
  /**
   * The name of the job it is running, as it says in its log; `null`
   * when it runs none, and when it runs one whose name cannot be told.
   */
  job: string | null
  /** Whether it is replaced by a new runner once it has finished its job. */
  replace: boolean
  /**
   * What GitHub says of it; `null` when the panel has no account on
   * GitHub, or could not ask it.
   */
  github: GitHubView | null
  /** Which Docker its jobs are given. */
  docker: DockerAccess
}

/** What GitHub says of a runner, which is not what its container does. */
export interface GitHubView {
  /** Connected to GitHub, registered but not connected, or not listed at all. */
  status: 'online' | 'offline' | 'unregistered'
  /** Whether GitHub has it running a job. */
  busy: boolean
}

/** A forge runners can be made for, and whether the panel has an account on it. */
export interface ForgeAccount {
  forge: Forge
  /** Whether the panel can ask it for registration tokens, so a runner needs none given. */
  account: boolean
}

/** One line a runner logged, without its line break, as the API answers it. */
export interface LogLine {
  /** The output it was written to. */
  stream: 'stdout' | 'stderr'
  text: string
  /** When it was logged, in UTC, to the millisecond (`2026-11-10T07:07:20.123Z`); `null` when the panel's runtime does not say. */
  time: string | null
}

/** How many of a runner's latest log lines the panel shows. */
export const LOG_LINES = 200

/** When a line was logged, as a clock in this browser's time zone shows it: `08:07:20`. */
export function logClock(time: string): string {
  const date = new Date(time)
  return [date.getHours(), date.getMinutes(), date.getSeconds()]
    .map((part) => String(part).padStart(2, '0'))
    .join(':')
}

const moment = new Intl.DateTimeFormat(undefined, {
  year: 'numeric',
  month: 'short',
  day: 'numeric',
  hour: '2-digit',
  minute: '2-digit',
  second: '2-digit',
  fractionalSecondDigits: 3,
  hourCycle: 'h23',
})

/** When a line was logged, day and time to the millisecond, in this browser's time zone. */
export function logMoment(time: string): string {
  return moment.format(new Date(time))
}

/** A runner image runners can be created from. */
export interface RunnerImage {
  key: string
  forge: Forge
  image: string
  description: string
  /** Whether Docker has it, so a runner can be created from it at once. */
  present: boolean
  /** The pull the panel was last asked for of it; `null` when that ended well, or there was none. */
  pull: ImagePull | null
}

/** A pull of an image: under way, and how far along, or failed, and why. */
export type ImagePull =
  | {
      status: 'pulling'
      /** Hundredths of the way, 0 to 100; `null` while Docker cannot say. */
      progress: number | null
    }
  | { status: 'failed'; error: string }

/** What a runner is to be created as, and the token it registers with. */
export interface NewRunner {
  url: string
  name: string
  /** Left out or blank, the panel asks GitHub for one, which takes an account there. */
  token?: string
  labels: string[]
  lifecycle: Lifecycle
  /** The most CPUs it may use, `1.5`; no limit when left out. */
  cpus?: string
  /** The most memory it may use, `4g`; no limit when left out. */
  memory?: string
  /** Whether its jobs are given the host's GPUs; not when left out. */
  host_gpu?: boolean
  /** The key of the image; the forge's default when left out. */
  image?: string
  /** Whether it is replaced by a new runner after each job; not when left out. */
  replace?: boolean
  /** Which Docker its jobs are given; none when left out. */
  docker?: DockerAccess
}

/** Which runners to list. A criterion left empty narrows nothing. */
export interface RunnerFilters {
  owner?: string
  repository?: string
  scope?: ScopeKind | ''
  status?: RunnerStatus | ''
  label?: string
  q?: string
}

/**
 * How a runner is doing, as a person scanning the panel needs to know at a
 * glance: taking jobs (`up`), failing and being retried (`trouble`),
 * failed (`down`), or stopped as it was meant to be (`idle`).
 */
export type Health = 'up' | 'trouble' | 'down' | 'idle'

export function healthOf(runner: Runner): Health {
  switch (runner.status) {
    case 'running':
      return 'up'
    case 'restarting':
      return 'trouble'
    case 'dead':
      return 'down'
    case 'exited':
      return runner.exit_code === null || runner.exit_code === 0 ? 'idle' : 'down'
    case 'created':
    case 'paused':
      return 'idle'
  }
}

/** What a runner is doing, in a few words. */
export function statusText(runner: Runner): string {
  const code = runner.exit_code
  switch (runner.status) {
    case 'running':
      return isBusy(runner) ? `Running ${jobText(runner)}` : 'Running'
    case 'restarting':
      if (runner.registration_failed) return 'Could not register'
      return code !== null && code !== 0 ? `Restarting after exiting with ${code}` : 'Restarting'
    case 'exited':
      if (runner.registration_failed) return 'Could not register'
      if (code !== null && code !== 0) return `Failed, exited with ${code}`
      return runner.lifecycle === 'ephemeral' ? 'Done with its job' : 'Stopped'
    case 'created':
      return 'Created, not started'
    case 'paused':
      return 'Paused'
    case 'dead':
      return 'Dead'
  }
}

/** Whether a runner can be started: it is not running, nor being restarted. */
export function canStart(runner: Runner): boolean {
  return runner.status === 'exited' || runner.status === 'created'
}

/** Whether a runner can be stopped: it runs, or is being restarted. */
export function canStop(runner: Runner): boolean {
  return runner.status === 'running' || runner.status === 'restarting' || runner.status === 'paused'
}

/**
 * Whether a runner is running a job now, which stopping or deleting it
 * would cancel. The one place the panel decides it: whatever needs to
 * know (the runner's status in words, the summary's count, what is
 * asked before it is stopped or deleted) asks here.
 *
 * Busy as its own log tells, or as GitHub says when the panel has an
 * account there. GitHub's word counts only while the container runs: it
 * is up to half a minute old, and a stopped container runs no job.
 */
export function isBusy(runner: Runner): boolean {
  return runner.busy || (runner.status === 'running' && runner.github?.busy === true)
}

/** The job a busy runner is running, in words: `job build`, or `a job` when its name is not known. */
export function jobText(runner: Runner): string {
  return runner.job === null ? 'a job' : `job ${runner.job}`
}

/**
 * What stopping or deleting a runner now would do to the job it is
 * running, for the question asked before either; `null` when it runs
 * none.
 */
export function jobWarning(runner: Runner): string | null {
  return isBusy(runner) ? `It is running ${jobText(runner)}, which will be cancelled.` : null
}

/** The runners of one owner on one forge. */
export interface OwnerGroup {
  key: string
  owner: string
  /** The forge's host: `github.com`. */
  host: string
  runners: Runner[]
}

/**
 * Runners grouped by the user or organization they serve, groups in
 * alphabetical order and runners in the order given. Owners are told apart
 * without case, as forges tell them apart.
 */
export function groupByOwner(runners: Runner[]): OwnerGroup[] {
  const groups = new Map<string, OwnerGroup>()
  for (const runner of runners) {
    const host = new URL(runner.url).host
    const key = `${host}/${runner.owner.toLowerCase()}`
    let group = groups.get(key)
    if (group === undefined) {
      group = { key, owner: runner.owner, host, runners: [] }
      groups.set(key, group)
    }
    group.runners.push(runner)
  }
  return [...groups.values()].sort(
    (a, b) => byText(a.owner, b.owner) || byText(a.host, b.host),
  )
}

/** How many runners there are of each health. */
export function summarize(runners: Runner[]): Record<Health, number> {
  const counts: Record<Health, number> = { up: 0, trouble: 0, down: 0, idle: 0 }
  for (const runner of runners) counts[healthOf(runner)] += 1
  return counts
}

/** Every owner runners serve, each once, in alphabetical order. */
export function ownersOf(runners: Runner[]): string[] {
  return distinct(runners.map((runner) => runner.owner))
}

/** Every repository runners serve (of `owner` alone, if given). */
export function repositoriesOf(runners: Runner[], owner?: string): string[] {
  return distinct(
    runners
      .filter((runner) => !owner || sameName(runner.owner, owner))
      .flatMap((runner) => (runner.repository === null ? [] : [runner.repository])),
  )
}

/** Every label runners are registered with. */
export function labelsOf(runners: Runner[]): string[] {
  return distinct(runners.flatMap((runner) => runner.labels))
}

/** The filters as query parameters, leaving out empty ones. */
export function toQuery(filters: RunnerFilters): URLSearchParams {
  const query = new URLSearchParams()
  for (const [name, value] of Object.entries(filters)) {
    const trimmed = typeof value === 'string' ? value.trim() : ''
    if (trimmed !== '') query.set(name, trimmed)
  }
  return query
}

/** Whether any filter narrows the list. */
export function isFiltering(filters: RunnerFilters): boolean {
  return toQuery(filters).size > 0
}

/** How long ago a runner was created, as a person would say it. */
export function createdAgo(runner: Runner, now: Date = new Date()): string {
  const seconds = Math.round(runner.created_at - now.getTime() / 1000)
  const format = new Intl.RelativeTimeFormat('en', { numeric: 'auto' })
  const units: [Intl.RelativeTimeFormatUnit, number][] = [
    ['day', 86_400],
    ['hour', 3_600],
    ['minute', 60],
  ]
  for (const [unit, length] of units) {
    if (Math.abs(seconds) >= length) return format.format(Math.round(seconds / length), unit)
  }
  return 'just now'
}

function distinct(names: string[]): string[] {
  const kept = new Map<string, string>()
  for (const name of names) {
    if (!kept.has(name.toLowerCase())) kept.set(name.toLowerCase(), name)
  }
  return [...kept.values()].sort(byText)
}

function sameName(a: string, b: string): boolean {
  return a.toLowerCase() === b.toLowerCase()
}

function byText(a: string, b: string): number {
  return a.localeCompare(b, 'en', { sensitivity: 'base' })
}

const memoryUnits: Record<string, string> = { t: 'TiB', g: 'GiB', m: 'MiB', k: 'KiB', b: 'bytes' }

/** A memory limit as a person reads it: `4g` is `4 GiB`. */
export function memoryText(memory: string): string {
  const match = /^(\d+)([tgmkb])$/.exec(memory)
  return match === null ? memory : `${match[1]} ${memoryUnits[match[2]!]}`
}

/** A CPU limit as a person reads it: `1` is `1 CPU`, `0.5` is `0.5 CPUs`. */
export function cpusText(cpus: string): string {
  return cpus === '1' ? '1 CPU' : `${cpus} CPUs`
}

/** What a runner may use of its host, in words; `null` when nothing is limited. */
export function limitsText(runner: Runner): string | null {
  const limits = [
    runner.cpus === null ? null : cpusText(runner.cpus),
    runner.memory === null ? null : `${memoryText(runner.memory)} of memory`,
  ].filter((limit) => limit !== null)
  return limits.length === 0 ? null : `Up to ${limits.join(' and ')}`
}

/**
 * What GitHub says of a runner, in a few words; `null` when the panel
 * does not know: it has no account on GitHub, or could not ask.
 */
export function githubText(runner: Runner): string | null {
  switch (runner.github?.status) {
    case undefined:
      return null
    case 'online':
      return runner.github.busy ? 'Busy on GitHub' : 'Idle on GitHub'
    case 'offline':
      return 'Offline on GitHub'
    case 'unregistered':
      return 'Not registered on GitHub'
  }
}
