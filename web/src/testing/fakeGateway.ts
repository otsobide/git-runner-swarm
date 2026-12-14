import { GatewayError, type LogFollower, type LogFollowing, type RunnersGateway } from '../core/gateway'
import {
  type ForgeAccount,
  LOG_LINES,
  type LogLine,
  type NewRunner,
  type Runner,
  type RunnerFilters,
  type RunnerImage,
} from '../core/runner'
import type { Session } from '../core/session'

/** A runner as the API would answer it, with whatever differs given. */
export function aRunner(overrides: Partial<Runner> = {}): Runner {
  return {
    id: crypto.randomUUID(),
    forge: 'github',
    url: 'https://github.com/otsobide/mindweaver',
    owner: 'otsobide',
    repository: 'mindweaver',
    scope: 'repository',
    name: 'builder',
    labels: [],
    lifecycle: 'persistent',
    cpus: null,
    memory: null,
    host_docker: overrides.docker === 'host',
    host_gpu: false,
    image: 'ghcr.io/actions/actions-runner:latest',
    status: 'running',
    exit_code: null,
    registration_failed: false,
    created_at: Math.floor(Date.now() / 1000),
    busy: false,
    job: null,
    replace: false,
    github: null,
    docker: 'none',
    ...overrides,
  }
}

export const officialImage: RunnerImage = {
  key: 'github-official',
  forge: 'github',
  image: 'ghcr.io/actions/actions-runner:latest',
  description: 'GitHub’s official runner image',
  present: true,
  pull: null,
}

/**
 * A gateway holding runners in memory, which records every call made to
 * it. Like the API, it answers copies, fresh each time, as parsed from a
 * response: changing `runners` is a change on the server, seen on the
 * next call. Filters match on owner and status alone, which is as much as
 * the panel's state needs of them. `failWith` makes the next call fail.
 * Given a `password`, it refuses everything but the session's own calls
 * until logged in, as the API does.
 * A pull asked for stays under way until a test ends it, by changing
 * `images` as Docker would.
 */
export class FakeGateway implements RunnersGateway {
  runners: Runner[]
  images: RunnerImage[] = [copy(officialImage)]
  calls: string[] = []
  failWith: GatewayError | null = null
  /** What each runner has logged, by its id. */
  logs: Record<string, LogLine[]> = {}
  /** The password the panel asks for, or null for a panel that asks for none. */
  password: string | null = null
  /** Whether this browser is logged in. Set back to false, its session has ended on the server. */
  loggedIn = false
  /** Whether the panel has an account on GitHub: none, unless a test gives it one. */
  account = false
  /**
   * Whether a log can be followed: when not, following one never begins,
   * as behind a proxy that holds the lines back.
   */
  followsLogs = true
  /** Who follows each runner's log, by the runner's id. */
  private followers = new Map<string, LogFollower>()

  constructor(runners: Runner[] = []) {
    this.runners = runners
  }

  async listRunners(filters: RunnerFilters = {}): Promise<Runner[]> {
    this.record(`list ${new URLSearchParams(clean(filters)).toString()}`.trim())
    return this.runners
      .filter(
        (runner) =>
          (!filters.owner || runner.owner === filters.owner) &&
          (!filters.status || runner.status === filters.status),
      )
      .map(copy)
  }

  async listImages(): Promise<RunnerImage[]> {
    this.record('images')
    return this.images.map(copy)
  }

  async createRunner(newRunner: NewRunner): Promise<Runner> {
    this.record(`create ${newRunner.name}`)
    const [owner = '', repository = null] = new URL(newRunner.url).pathname.split('/').filter(Boolean)
    const runner = aRunner({
      name: newRunner.name,
      url: newRunner.url,
      owner,
      repository,
      scope: repository === null ? 'owner' : 'repository',
      labels: newRunner.labels,
      lifecycle: newRunner.lifecycle,
      cpus: newRunner.cpus ?? null,
      memory: newRunner.memory ?? null,
      host_gpu: newRunner.host_gpu ?? false,
      replace: newRunner.replace ?? false,
      docker: newRunner.docker ?? 'none',
    })
    this.runners = [runner, ...this.runners]
    return copy(runner)
  }

  async startRunner(id: string): Promise<Runner> {
    this.record(`start ${id}`)
    return this.update(id, { status: 'running', exit_code: null, registration_failed: false })
  }

  async stopRunner(id: string): Promise<Runner> {
    this.record(`stop ${id}`)
    return this.update(id, { status: 'exited', exit_code: 0, busy: false, job: null })
  }

  async deleteRunner(id: string): Promise<void> {
    this.record(`delete ${id}`)
    this.runners = this.runners.filter((runner) => runner.id !== id)
  }

  async runnerLogs(id: string, lines = LOG_LINES): Promise<LogLine[]> {
    this.record(`logs ${id}`)
    if (!this.runners.some((runner) => runner.id === id)) throw new GatewayError(`there is no runner ${id}`, 404, null)
    return (this.logs[id] ?? []).slice(-lines).map((line) => ({ ...line }))
  }

  /**
   * Follows a runner's log, a moment after it is asked, as a stream
   * would: its latest lines, or those after `from.after`, each line's
   * cursor its place in the runner's log, then the lines `log` has it
   * log, until `endLog`; the log of a runner not running ends at once.
   * The log of a runner it does not have cannot be followed.
   */
  followRunnerLogs(id: string, from: LogFollowing, follower: LogFollower): () => void {
    this.calls.push(`follow ${id}${from.after ? ` after ${from.after}` : ''}`)
    let following = true
    void Promise.resolve().then(() => {
      const runner = this.runners.find((runner) => runner.id === id)
      if (!following || !this.followsLogs) return
      if (runner === undefined) {
        following = false
        follower.onUnavailable()
        return
      }
      this.followers.set(id, follower)
      follower.onReady()
      const lines = this.logs[id] ?? []
      const first = from.after ? Number(from.after) + 1 : Math.max(0, lines.length - from.lines)
      lines.slice(first).forEach((line, index) => follower.onLine({ ...line }, String(first + index)))
      if (runner.status !== 'running') this.endLog(id)
    })
    return () => {
      following = false
      if (this.followers.get(id) === follower) this.followers.delete(id)
    }
  }

  runnerLogDownloadUrl(id: string): string {
    return `/fake/runners/${id}/logs/download`
  }

  /** Has a runner log `line`, given at once to whoever follows its log. */
  log(id: string, line: LogLine): void {
    const lines = (this.logs[id] ??= [])
    lines.push(line)
    this.followers.get(id)?.onLine({ ...line }, String(lines.length - 1))
  }

  /** Ends the log followed of a runner, as the runner stopping does. */
  endLog(id: string): void {
    const follower = this.followers.get(id)
    this.followers.delete(id)
    follower?.onEnded()
  }

  /** Drops the connection a runner's log is followed over, which the gateway then makes again. */
  dropLog(id: string): void {
    this.followers.get(id)?.onInterrupted()
  }

  /** Makes again the connection a runner's log is followed over. */
  reconnectLog(id: string): void {
    this.followers.get(id)?.onReady()
  }

  /** Whether anyone follows a runner's log. */
  isFollowing(id: string): boolean {
    return this.followers.has(id)
  }

  async pullImage(key: string): Promise<RunnerImage> {
    this.record(`pull ${key}`)
    const image = this.images.find((image) => image.key === key)
    if (image === undefined) throw new GatewayError(`there is no runner image \`${key}\``, 404, null)
    image.pull = { status: 'pulling', progress: null }
    return copy(image)
  }

  async listForges(): Promise<ForgeAccount[]> {
    this.record('forges')
    return [{ forge: 'github', account: this.account }]
  }

  async session(): Promise<Session> {
    this.record('session', 'open')
    return { login: this.password !== null, authenticated: this.password === null || this.loggedIn }
  }

  async logIn(password: string): Promise<void> {
    this.record('log in', 'open')
    if (this.password === null) return
    if (password !== this.password) throw new GatewayError('that is not the panel\'s password', 401, null)
    this.loggedIn = true
  }

  async logOut(): Promise<void> {
    this.record('log out', 'open')
    this.loggedIn = false
  }

  /** Records a call, and fails it as asked to, or for want of a session unless it is `open` to anyone. */
  private record(call: string, open?: 'open') {
    this.calls.push(call)
    const failure = this.failWith
    if (failure !== null) {
      this.failWith = null
      throw failure
    }
    if (open === undefined && this.password !== null && !this.loggedIn) {
      throw new GatewayError('this panel asks for its password: log in, or send it as a bearer token', 401, null)
    }
  }

  private update(id: string, changes: Partial<Runner>): Runner {
    const runner = this.runners.find((runner) => runner.id === id)
    if (runner === undefined) throw new GatewayError(`there is no runner ${id}`, 404, null)
    Object.assign(runner, changes)
    return copy(runner)
  }
}

/** What is answered as a response would carry it: through JSON, so a copy of it. */
function copy<T>(answered: T): T {
  return JSON.parse(JSON.stringify(answered)) as T
}

function clean(filters: RunnerFilters): Record<string, string> {
  return Object.fromEntries(Object.entries(filters).filter(([, value]) => value))
}
