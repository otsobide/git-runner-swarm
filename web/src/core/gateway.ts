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
