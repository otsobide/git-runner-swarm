import { onScopeDispose, ref, shallowRef } from 'vue'

import { asGatewayError, type GatewayError, type LogCursor, type RunnersGateway } from '../core/gateway'
import { type LogLine, logClock, logMoment, type Runner } from '../core/runner'

/** How many of a runner's latest lines following its log begins with. */
export const FOLLOW_LINES = 1_000

/** The most lines kept in the page; past them, the oldest are dropped. */
export const MAX_SHOWN_LINES = 5_000

/** How long following a log may take to begin before the log is read every few seconds instead. */
export const FOLLOW_WAIT_MS = 5_000

/** How often a log that ended is looked at again, to follow it once its runner runs again. */
export const REFOLLOW_EVERY_MS = 2_000

/** How long after each answer a log read every few seconds is asked for again. */
export const LOG_POLL_EVERY_MS = 3_000

/**
 * How long lines that come together are gathered before the page shows
 * them: a burst of hundreds is drawn once, not once a line.
 */
const GATHER_MS = 100

/**
 * How long a log followed again once its runner was listed running waits
 * for a line before it says it is live: the runner may have stopped since
 * it was listed, and its log end at once.
 */
const LIVE_AFTER_MS = 1_000

/**
 * How the log reaches the page: being connected to, `live` as it is
 * logged, `reconnecting` after the connection dropped, `stopped` with its
 * runner, or, when it cannot be followed, `polling`, read every few
 * seconds.
 */
export type LogConnection = 'connecting' | 'live' | 'reconnecting' | 'stopped' | 'polling'

/**
 * A line as the page shows it: with a key of its own, so a line kept is
 * not drawn again, and its time as a person reads it, worked out once,
 * when the line comes, rather than each time the page is drawn.
 */
export interface ShownLine extends LogLine {
  key: number
  /** Its time on a clock, `08:07:20`, in this browser's time zone. */
  clock: string | null
  /** Its time in full, with its day and millisecond. */
  moment: string | null
}

export interface RunnerLogsOptions {
  followWait?: number
  refollowEvery?: number
  pollEvery?: number
  maxLines?: number
}

/**
 * A runner's log, followed for as long as the scope it was created in
 * lasts: its latest lines, then each line as it is logged, the oldest
 * dropped past `maxLines`.
 *
 * A dropped connection is made again by the gateway, picking up where it
 * was. When the runner stops, the log ends; once the runner is listed
 * running again (`runner` answers it as last listed), the log is followed
 * again from where it got to, so the new run's lines follow the old
 * ones. If the log cannot be followed at all, it is read every few
 * seconds instead, its latest lines whole, as a panel without live logs
 * did.
 */
export function useRunnerLogs(gateway: RunnersGateway, runner: () => Runner, options: RunnerLogsOptions = {}) {
  const {
    followWait = FOLLOW_WAIT_MS,
    refollowEvery = REFOLLOW_EVERY_MS,
    pollEvery = LOG_POLL_EVERY_MS,
    maxLines = MAX_SHOWN_LINES,
  } = options
  const id = runner().id

  const lines = shallowRef<ShownLine[]>([])
  const loading = ref(true)
  /** Why the log could not be read the last time it was asked for, every few seconds. */
  const error = ref<GatewayError | null>(null)
  const connection = ref<LogConnection>('connecting')

  let ended = false
  let stopFollowing: (() => void) | null = null
  /** Where the page got to in the log: the last line it was given. */
  let cursor: LogCursor | null = null
  let nextKey = 0
  let gathered: ShownLine[] = []
  let gathering: ReturnType<typeof setTimeout> | undefined
  let waiting: ReturnType<typeof setTimeout> | undefined
  let goingLive: ReturnType<typeof setTimeout> | undefined
  let lookingAgain: ReturnType<typeof setTimeout> | undefined
  let polling: ReturnType<typeof setTimeout> | undefined

  function shown(line: LogLine): ShownLine {
    return {
      ...line,
      key: nextKey++,
      clock: line.time === null ? null : logClock(line.time),
      moment: line.time === null ? null : logMoment(line.time),
    }
  }

  /** Shows the lines gathered, dropping the oldest past the most kept. */
  function show(): void {
    clearTimeout(gathering)
    gathering = undefined
    if (gathered.length === 0) return
    const all = lines.value.concat(gathered)
    gathered = []
    lines.value = all.length > maxLines ? all.slice(all.length - maxLines) : all
  }

  function follow(): void {
    const again = connection.value === 'stopped'
    waiting = setTimeout(readEveryFewSeconds, followWait)
    try {
      stopFollowing = gateway.followRunnerLogs(id, { lines: FOLLOW_LINES, after: cursor }, {
        onReady() {
          clearTimeout(waiting)
          loading.value = false
          error.value = null
          // Followed from nowhere it got to, the log begins again with its
          // latest lines, which replace what the page has.
          if (cursor === null) {
            lines.value = []
            gathered = []
          }
          if (again && connection.value === 'stopped') {
            goingLive ??= setTimeout(() => (connection.value = 'live'), LIVE_AFTER_MS)
          } else {
            connection.value = 'live'
          }
        },
        onLine(line, at) {
          if (at !== null) cursor = at
          gathered.push(shown(line))
          gathering ??= setTimeout(show, GATHER_MS)
          if (connection.value === 'stopped') {
            clearTimeout(goingLive)
            goingLive = undefined
            connection.value = 'live'
          }
        },
        onInterrupted() {
          connection.value = 'reconnecting'
        },
        onEnded() {
          clearTimeout(goingLive)
          goingLive = undefined
          stopFollowing = null
          show()
          loading.value = false
          connection.value = 'stopped'
          lookingAgain = setTimeout(followOnceRunning, refollowEvery)
        },
        onUnavailable() {
          readEveryFewSeconds()
        },
      })
    } catch {
      readEveryFewSeconds()
    }
  }

  function followOnceRunning(): void {
    if (ended) return
    if (runner().status === 'running') follow()
    else lookingAgain = setTimeout(followOnceRunning, refollowEvery)
  }

  /** Gives up following the log, and reads its latest lines every few seconds instead. */
  function readEveryFewSeconds(): void {
    if (ended || connection.value === 'polling') return
    stopFollowing?.()
    stopFollowing = null
    for (const timer of [waiting, gathering, goingLive, lookingAgain]) clearTimeout(timer)
    gathered = []
    connection.value = 'polling'
    void refresh()
  }

  async function refresh(): Promise<void> {
    try {
      lines.value = (await gateway.runnerLogs(id)).map(shown)
      error.value = null
    } catch (failure) {
      error.value = asGatewayError(failure)
    } finally {
      loading.value = false
    }
    if (!ended) polling = setTimeout(() => void refresh(), pollEvery)
  }

  follow()
  onScopeDispose(() => {
    ended = true
    stopFollowing?.()
    for (const timer of [waiting, gathering, goingLive, lookingAgain, polling]) clearTimeout(timer)
  })

  return { lines, loading, error, connection }
}
