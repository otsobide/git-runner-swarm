import type { ForgeAccount, LogLine, NewRunner, Runner, RunnerFilters, RunnerImage } from './runner'
import type { Session } from './session'

/**
 * Where the panel gets runners from, and sends what is done to them: the
 * port the panel's state works through. The HTTP adapter implements it
 * against the API; tests, with a fake.
 */
export interface RunnersGateway {
  listRunners(filters?: RunnerFilters): Promise<Runner[]>
  listImages(): Promise<RunnerImage[]>
  createRunner(runner: NewRunner): Promise<Runner>
  startRunner(id: string): Promise<Runner>
  stopRunner(id: string): Promise<Runner>
  deleteRunner(id: string): Promise<void>
  /** The latest lines a runner logged, oldest first, `lines` of them at most. */
  runnerLogs(id: string, lines?: number): Promise<LogLine[]>
  /** Whether the panel asks for a password, and whether this browser is logged in. */
  session(): Promise<Session>
  /** Logs this browser in. Fails, with status 401, when `password` is not the panel's. */
  logIn(password: string): Promise<void>
  /** Logs this browser out. */
  logOut(): Promise<void>
  /** The forges runners can be made for, and whether the panel has an account on each. */
  listForges(): Promise<ForgeAccount[]>
  /**
   * Has an image pulled, whether or not Docker has it, and answers the
   * image as its pull begins. The pull goes on after the answer:
   * `listImages` says how it is doing.
   */
  pullImage(key: string): Promise<RunnerImage>
  /**
   * Follows a runner's log: its latest lines, or those after where the
   * reader got to, then each line as it is logged, told to `follower` as
   * they come, until the function answered is called.
   */
  followRunnerLogs(id: string, from: LogFollowing, follower: LogFollower): () => void
  /** Where a runner's whole log is downloaded from, each line after its time. */
  runnerLogDownloadUrl(id: string): string
}

/**
 * Where a reader of a runner's log has got to, as the API says with each
 * line: following again from it gives the lines after it, and none it has.
 */
export type LogCursor = string

/** Where to begin following a runner's log. */
export interface LogFollowing {
  /** How many of the latest lines to begin with. */
  lines: number
  /** Where the reader got to: then it is given the lines after it alone. */
  after?: LogCursor | null
}

/** What happens to a runner's log followed, as it happens. */
export interface LogFollower {
  /**
   * The log comes through: its lines follow, then each as it is logged.
   * Said again each time a dropped connection is made again.
   */
  onReady(): void
  /** A line, in the order logged, and where a reader who has it got to. */
  onLine(line: LogLine, cursor: LogCursor | null): void
  /** The connection dropped; the gateway is making it again, to pick up where it was. */
  onInterrupted(): void
  /** The runner stopped: no more lines come, until it is started and its log followed again. */
  onEnded(): void
  /**
   * The log cannot be followed: the panel's server refused, or what is
   * between it and the panel does not let it through. The gateway has
   * stopped trying.
   */
  onUnavailable(): void
}

/**
 * A request that failed: refused by the API, which says why and, when one
 * value is to blame, which field holds it; or never answered at all, when
 * `status` is null.
 */
export class GatewayError extends Error {
  readonly status: number | null
  readonly field: string | null

  constructor(message: string, status: number | null, field: string | null) {
    super(message)
    this.name = 'GatewayError'
    this.status = status
    this.field = field
  }
}

/** Whatever was thrown, as a GatewayError: one never answered, unless it is one. */
export function asGatewayError(error: unknown): GatewayError {
  return error instanceof GatewayError
    ? error
    : new GatewayError(error instanceof Error ? error.message : String(error), null, null)
}
