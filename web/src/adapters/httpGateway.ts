import { GatewayError, type RunnersGateway } from '../core/gateway'
import {
  type ForgeAccount,
  LOG_LINES,
  type LogLine,
  type NewRunner,
  type Runner,
  type RunnerFilters,
  type RunnerImage,
  toQuery,
} from '../core/runner'
import type { Session } from '../core/session'

type Fetch = (input: string, init?: RequestInit) => Promise<Response>

/** As much of the browser's `EventSource` as the gateway uses. */
export interface EventSourceLike {
  readonly readyState: number
  addEventListener(type: string, listener: (event: Event) => void): void
  close(): void
}

/** What `EventSource#readyState` is once the browser has stopped trying. */
const CLOSED = 2

/**
 * The gateway over the panel's HTTP API, at `base`. `fetch`, and
 * `openEvents`, which opens an `EventSource`, are the browser's unless
 * others are given, as tests give them.
 */
export function httpGateway(
  base = '/api',
  fetch: Fetch = (input, init) => globalThis.fetch(input, init),
  openEvents: (url: string) => EventSourceLike = (url) => new EventSource(url),
): RunnersGateway {
  async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
    const headers: Record<string, string> = { Accept: 'application/json' }
    if (init.body !== undefined) headers['Content-Type'] = 'application/json'

    let response: Response
    try {
      response = await fetch(`${base}${path}`, { ...init, headers })
    } catch {
      throw new GatewayError('The panel’s server cannot be reached. Check that it is running.', null, null)
    }

    if (!response.ok) {
      const body: unknown = await response.json().catch(() => null)
      const { error, field } = isErrorBody(body) ? body : { error: undefined, field: undefined }
      const answered = [response.status, response.statusText].filter(Boolean).join(' ')
      throw new GatewayError(
        error ?? `The panel’s server answered ${answered}.`,
        response.status,
        field ?? null,
      )
    }
    return (response.status === 204 ? undefined : await response.json()) as T
  }

  const runner = (id: string) => `/runners/${encodeURIComponent(id)}`

  return {
    listRunners(filters = {}) {
      const query = toQuery(filters).toString()
      return request<Runner[]>(query === '' ? '/runners' : `/runners?${query}`)
    },

    listImages() {
      return request<RunnerImage[]>('/images')
    },

    createRunner(newRunner: NewRunner) {
      // What was left blank is left out, for the API's default.
      const { image, cpus, memory, token, ...rest } = newRunner
      const body = { ...rest, ...given({ token, cpus, memory, image }) }
      return request<Runner>('/runners', { method: 'POST', body: JSON.stringify(body) })
    },

    startRunner(id) {
      return request<Runner>(`${runner(id)}/start`, { method: 'POST' })
    },

    stopRunner(id) {
      return request<Runner>(`${runner(id)}/stop`, { method: 'POST' })
    },

    deleteRunner(id) {
      return request<void>(runner(id), { method: 'DELETE' })
    },

    async runnerLogs(id, lines = LOG_LINES) {
      const answer = await request<{ lines: LogLine[] }>(`${runner(id)}/logs?lines=${lines}`)
      return answer.lines
    },

    session() {
      return request<Session>('/session')
    },

    // The session is a cookie the server sets and the browser keeps: the
    // panel never holds it, and sends it with every request without being
    // told to.
    logIn(password) {
      return request<void>('/session', { method: 'POST', body: JSON.stringify({ password }) })
    },

    logOut() {
      return request<void>('/session', { method: 'DELETE' })
    },

    listForges() {
      return request<ForgeAccount[]>('/forges')
    },

    pullImage(key) {
      return request<RunnerImage>(`/images/${encodeURIComponent(key)}/pull`, { method: 'POST' })
    },

    /**
     * Over server-sent events, which the browser follows again on its own
     * after a dropped connection, saying where it got to, the id of the
     * last line it had. A runner that stops ends them, and they are
     * closed then, before the browser would follow again.
     */
    followRunnerLogs(id, from, follower) {
      const query = new URLSearchParams({ lines: String(from.lines) })
      if (from.after) query.set('after', from.after)
      const events = openEvents(`${base}${runner(id)}/logs/stream?${query}`)
      let following = true
      const stop = () => {
        following = false
        events.close()
      }

      events.addEventListener('ready', () => {
        if (following) follower.onReady()
      })
      events.addEventListener('line', (event) => {
        if (!following) return
        const { data, lastEventId } = event as MessageEvent<string>
        // A line of no time has no id of its own, and is given the last
        // line's: where its reader got to, still.
        follower.onLine(JSON.parse(data) as LogLine, lastEventId === '' ? null : lastEventId)
      })
      events.addEventListener('end', () => {
        if (!following) return
        stop()
        follower.onEnded()
      })
      events.addEventListener('error', () => {
        if (!following) return
        if (events.readyState === CLOSED) {
          following = false
          follower.onUnavailable()
        } else {
          follower.onInterrupted()
        }
      })
      return stop
    },

    runnerLogDownloadUrl(id) {
      return `${base}${runner(id)}/logs/download`
    },
  }
}

/** The fields given a value that is not blank. */
function given(fields: Record<string, string | undefined>): Record<string, string> {
  return Object.fromEntries(
    Object.entries(fields).filter((field): field is [string, string] => (field[1] ?? '').trim() !== ''),
  )
}

function isErrorBody(body: unknown): body is { error?: string; field?: string } {
  return typeof body === 'object' && body !== null && 'error' in body
}
