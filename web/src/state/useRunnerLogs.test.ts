import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope, ref } from 'vue'

import { logClock, type LogLine, type Runner } from '../core/runner'
import { aRunner, FakeGateway } from '../testing/fakeGateway'
import { type RunnerLogsOptions, useRunnerLogs } from './useRunnerLogs'

const line = (text: string, time: string | null = null): LogLine => ({ stream: 'stdout', text, time })

/** A runner's log over `gateway`, followed, in a scope the test ends; `runner` is the runner as last listed. */
async function opened(gateway: FakeGateway, runner = ref<Runner>(gateway.runners[0]!), options: RunnerLogsOptions = {}) {
  const scope = effectScope()
  const logs = scope.run(() =>
    useRunnerLogs(gateway, () => runner.value, { followWait: 5_000, refollowEvery: 2_000, pollEvery: 1_000, ...options }),
  )!
  await flushPromises()
  return { logs, scope, runner }
}

/** Lets the lines that came be shown. */
async function shown() {
  await vi.advanceTimersByTimeAsync(200)
}

const texts = (lines: LogLine[]) => lines.map((line) => line.text)

describe('useRunnerLogs', () => {
  beforeEach(() => vi.useFakeTimers())
  afterEach(() => vi.useRealTimers())

  it('follows the runner’s log from its latest lines, each with its time as read', async () => {
    const runner = aRunner({ name: 'builder' })
    const gateway = new FakeGateway([runner])
    gateway.logs[runner.id] = [line('√ Connected to GitHub', '2026-11-10T07:07:20.123Z'), line('Listening for Jobs')]

    const { logs, scope } = await opened(gateway)
    await shown()

    expect(logs.loading.value).toBe(false)
    expect(logs.connection.value).toBe('live')
    expect(texts(logs.lines.value)).toEqual(['√ Connected to GitHub', 'Listening for Jobs'])
    expect(logs.lines.value[0]!.clock).toBe(logClock('2026-11-10T07:07:20.123Z'))
    expect(logs.lines.value[1]!.clock).toBeNull()
    expect(gateway.calls).toEqual([`follow ${runner.id}`])
    scope.stop()
  })

  it('shows each line as it is logged, without reading the log again', async () => {
    const runner = aRunner()
    const gateway = new FakeGateway([runner])
    const { logs, scope } = await opened(gateway)

    gateway.log(runner.id, line('Running job: build'))
    gateway.log(runner.id, line('Job build completed'))
    await shown()

    expect(texts(logs.lines.value)).toEqual(['Running job: build', 'Job build completed'])
    expect(gateway.calls).toEqual([`follow ${runner.id}`])
    scope.stop()
  })

  it('keeps the latest lines, dropping the oldest past the most it keeps', async () => {
    const runner = aRunner()
    const gateway = new FakeGateway([runner])
    const { logs, scope } = await opened(gateway, undefined, { maxLines: 3 })

    for (const number of [1, 2, 3, 4, 5]) gateway.log(runner.id, line(`line ${number}`))
    await shown()

    expect(texts(logs.lines.value)).toEqual(['line 3', 'line 4', 'line 5'])
    const keys = logs.lines.value.map((line) => line.key)
    expect(new Set(keys).size).toBe(3)
    scope.stop()
  })

  it('says when the connection dropped, and when it is made again', async () => {
    const runner = aRunner()
    const gateway = new FakeGateway([runner])
    const { logs, scope } = await opened(gateway)

    gateway.dropLog(runner.id)
    expect(logs.connection.value).toBe('reconnecting')
    gateway.reconnectLog(runner.id)
    expect(logs.connection.value).toBe('live')
    scope.stop()
  })

  it('follows the log again once its runner that stopped runs again, giving no line twice', async () => {
    const runner = aRunner()
    const gateway = new FakeGateway([runner])
    gateway.logs[runner.id] = [line('Listening for Jobs')]
    const { logs, scope, runner: listed } = await opened(gateway)

    gateway.log(runner.id, line('Runner stopped'))
    gateway.endLog(runner.id)
    listed.value = { ...runner, status: 'exited' }
    await vi.advanceTimersByTimeAsync(10_000)
    expect(logs.connection.value).toBe('stopped')
    expect(texts(logs.lines.value)).toEqual(['Listening for Jobs', 'Runner stopped'])
    expect(gateway.calls).toEqual([`follow ${runner.id}`])

    gateway.logs[runner.id]!.push(line('Listening for Jobs'))
    listed.value = { ...runner, status: 'running' }
    await vi.advanceTimersByTimeAsync(2_000)
    await shown()

    expect(gateway.calls).toEqual([`follow ${runner.id}`, `follow ${runner.id} after 1`])
    expect(texts(logs.lines.value)).toEqual(['Listening for Jobs', 'Runner stopped', 'Listening for Jobs'])
    expect(logs.connection.value).toBe('live')
    scope.stop()
  })

  it('says a log followed again is live only once a line comes, or a while passes without its end', async () => {
    const runner = aRunner()
    const gateway = new FakeGateway([runner])
    const { logs, scope } = await opened(gateway)

    gateway.endLog(runner.id)
    await vi.advanceTimersByTimeAsync(2_000)
    expect(logs.connection.value).toBe('stopped')
    gateway.endLog(runner.id)
    expect(logs.connection.value).toBe('stopped')

    await vi.advanceTimersByTimeAsync(2_000)
    await vi.advanceTimersByTimeAsync(1_000)
    expect(logs.connection.value).toBe('live')
    scope.stop()
  })

  it('reads the log every few seconds when following it never begins', async () => {
    const runner = aRunner()
    const gateway = new FakeGateway([runner])
    gateway.followsLogs = false
    gateway.logs[runner.id] = [line('Listening for Jobs')]
    const { logs, scope } = await opened(gateway)
    expect(logs.loading.value).toBe(true)

    await vi.advanceTimersByTimeAsync(5_000)
    expect(logs.connection.value).toBe('polling')
    expect(texts(logs.lines.value)).toEqual(['Listening for Jobs'])

    gateway.logs[runner.id] = [line('Running job: build')]
    await vi.advanceTimersByTimeAsync(1_000)
    expect(texts(logs.lines.value)).toEqual(['Running job: build'])

    scope.stop()
    await vi.advanceTimersByTimeAsync(5_000)
    expect(gateway.calls.filter((call) => call.startsWith('logs'))).toHaveLength(2)
    expect(gateway.isFollowing(runner.id)).toBe(false)
  })

  it('reads the log every few seconds when it cannot be followed, saying why it cannot be read', async () => {
    const gone = aRunner()
    const gateway = new FakeGateway([])

    const { logs, scope } = await opened(gateway, ref(gone))

    expect(logs.connection.value).toBe('polling')
    expect(logs.error.value?.message).toBe(`there is no runner ${gone.id}`)
    expect(logs.loading.value).toBe(false)
    scope.stop()
  })

  it('stops following once it is closed', async () => {
    const runner = aRunner()
    const gateway = new FakeGateway([runner])
    const { scope } = await opened(gateway)
    expect(gateway.isFollowing(runner.id)).toBe(true)

    scope.stop()
    gateway.endLog(runner.id)
    await vi.advanceTimersByTimeAsync(10_000)

    expect(gateway.isFollowing(runner.id)).toBe(false)
    expect(gateway.calls).toEqual([`follow ${runner.id}`])
  })
})
