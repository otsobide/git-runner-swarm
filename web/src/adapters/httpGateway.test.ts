import { describe, expect, it } from 'vitest'

import { GatewayError, type LogFollower } from '../core/gateway'
import type { LogLine, NewRunner } from '../core/runner'
import { type EventSourceLike, httpGateway } from './httpGateway'

interface Call {
  url: string
  method: string
  headers: Record<string, string>
  body: unknown
}

/** A gateway whose fetch records each call and answers `answer`. */
function gateway(answer: () => Response | Promise<Response>) {
  const calls: Call[] = []
  const fetch = async (url: string, init: RequestInit = {}) => {
    calls.push({
      url,
      method: init.method ?? 'GET',
      headers: (init.headers ?? {}) as Record<string, string>,
      body: init.body === undefined ? undefined : JSON.parse(init.body as string),
    })
    return answer()
  }
  return { gateway: httpGateway('/api', fetch), calls }
}

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  })
}

const newRunner: NewRunner = {
  url: 'https://github.com/otsobide/mindweaver',
  name: 'builder',
  token: 'AESOHC2S',
  labels: ['gpu'],
  lifecycle: 'persistent',
}

describe('httpGateway', () => {
  it('lists runners with the filters given as query parameters', async () => {
    const { gateway: api, calls } = gateway(() => json([]))

    await api.listRunners({ owner: 'otsobide', status: '', q: 'build' })
    await api.listRunners()

    expect(calls.map((call) => call.url)).toEqual([
      '/api/runners?owner=otsobide&q=build',
      '/api/runners',
    ])
  })

  it('creates a runner by posting it as JSON', async () => {
    const { gateway: api, calls } = gateway(() => json({ id: '1' }, 201))

    await api.createRunner({ ...newRunner, image: 'github-official' })

    expect(calls[0]).toEqual({
      url: '/api/runners',
      method: 'POST',
      headers: { Accept: 'application/json', 'Content-Type': 'application/json' },
      body: { ...newRunner, image: 'github-official' },
    })
  })

  it('leaves the image out when none was chosen, for the forge’s default', async () => {
    const { gateway: api, calls } = gateway(() => json({ id: '1' }, 201))

    await api.createRunner({ ...newRunner, image: '' })

    expect(calls[0]?.body).toEqual(newRunner)
  })

  it('sends the limits given, and leaves out those left blank', async () => {
    const { gateway: api, calls } = gateway(() => json({ id: '1' }, 201))

    await api.createRunner({ ...newRunner, cpus: '1.5', memory: ' ' })

    expect(calls[0]?.body).toEqual({ ...newRunner, cpus: '1.5' })
  })

  it('reads a runner’s latest log lines, as many as the panel shows unless told', async () => {
    const lines = [{ stream: 'stdout', text: 'Listening for Jobs', time: null }]
    const { gateway: api, calls } = gateway(() => json({ lines }))

    expect(await api.runnerLogs('a/b')).toEqual(lines)
    await api.runnerLogs('a/b', 10)

    expect(calls.map((call) => call.url)).toEqual([
      '/api/runners/a%2Fb/logs?lines=200',
      '/api/runners/a%2Fb/logs?lines=10',
    ])
  })

  it('starts, stops and deletes a runner at its own path', async () => {
    const { gateway: api, calls } = gateway(() => json({ id: 'a/b' }))

    await api.startRunner('a/b')
    await api.stopRunner('a/b')

    expect(calls.map((call) => `${call.method} ${call.url}`)).toEqual([
      'POST /api/runners/a%2Fb/start',
      'POST /api/runners/a%2Fb/stop',
    ])
  })

  it('answers nothing for a runner deleted', async () => {
    const { gateway: api, calls } = gateway(() => new Response(null, { status: 204 }))

    await expect(api.deleteRunner('1')).resolves.toBeUndefined()
    expect(calls[0]?.method).toBe('DELETE')
  })

  it('has an image pulled at its own path, and answers it as its pull begins', async () => {
    const pulling = { key: 'github/official', present: false, pull: { status: 'pulling', progress: null } }
    const { gateway: api, calls } = gateway(() => json(pulling, 202))

    expect(await api.pullImage('github/official')).toEqual(pulling)

    expect(calls.map((call) => `${call.method} ${call.url}`)).toEqual(['POST /api/images/github%2Fofficial/pull'])
    expect(calls[0]?.body).toBeUndefined()
  })

  it('fails with the API’s reason and the field it blames', async () => {
    const { gateway: api } = gateway(() =>
      json({ error: 'invalid URL: it names no owner or repository', field: 'URL' }, 422),
    )

    const error = await api.createRunner(newRunner).catch((error: unknown) => error)

    expect(error).toBeInstanceOf(GatewayError)
    expect(error).toMatchObject({
      message: 'invalid URL: it names no owner or repository',
      status: 422,
      field: 'URL',
    })
  })

  it('fails saying what the server answered when it gave no reason', async () => {
    const { gateway: api } = gateway(
      () => new Response('<html>Bad Gateway</html>', { status: 502, statusText: 'Bad Gateway' }),
    )

    await expect(api.listRunners()).rejects.toMatchObject({
      message: 'The panel’s server answered 502 Bad Gateway.',
      status: 502,
      field: null,
    })
  })

  it('fails saying the server cannot be reached when nothing answers', async () => {
    const { gateway: api } = gateway(() => Promise.reject(new TypeError('Failed to fetch')))

    await expect(api.listImages()).rejects.toMatchObject({ status: null })
  })

  it('asks whether the panel asks for a password, and whether this browser is logged in', async () => {
    const { gateway: api, calls } = gateway(() => json({ login: true, authenticated: false }))

    expect(await api.session()).toEqual({ login: true, authenticated: false })

    expect(calls.map((call) => `${call.method} ${call.url}`)).toEqual(['GET /api/session'])
  })

  it('logs in by posting the password, and out by deleting the session', async () => {
    const { gateway: api, calls } = gateway(() => new Response(null, { status: 204 }))

    await expect(api.logIn('correct horse')).resolves.toBeUndefined()
    await expect(api.logOut()).resolves.toBeUndefined()

    expect(calls).toEqual([
      {
        url: '/api/session',
        method: 'POST',
        headers: { Accept: 'application/json', 'Content-Type': 'application/json' },
        body: { password: 'correct horse' },
      },
      { url: '/api/session', method: 'DELETE', headers: { Accept: 'application/json' }, body: undefined },
    ])
  })

  it('fails with the API’s reason and a 401 for a wrong password, or for want of a session', async () => {
    const { gateway: api } = gateway(() => json({ error: 'that is not the panel\'s password' }, 401))

    await expect(api.logIn('correct horsf')).rejects.toMatchObject({
      message: 'that is not the panel\'s password',
      status: 401,
      field: null,
    })
    await expect(api.listRunners()).rejects.toBeInstanceOf(GatewayError)
  })

  it('leaves the token out when none was given, for the panel to ask GitHub for one', async () => {
    const { gateway: api, calls } = gateway(() => json({ id: '1' }, 201))
    const { token: _token, ...withoutToken } = newRunner

    await api.createRunner({ ...newRunner, token: '  ' })
    await api.createRunner(withoutToken)
    await api.createRunner({ ...withoutToken, lifecycle: 'ephemeral', replace: true })

    expect(calls[0]?.body).toEqual(withoutToken)
    expect(calls[1]?.body).toEqual(withoutToken)
    expect(calls[2]?.body).toEqual({ ...withoutToken, lifecycle: 'ephemeral', replace: true })
  })

  it('asks whether the panel has an account on each forge', async () => {
    const { gateway: api, calls } = gateway(() => json([{ forge: 'github', account: true }]))

    const forges = await api.listForges()

    expect(calls[0]).toMatchObject({ url: '/api/forges', method: 'GET' })
    expect(forges).toEqual([{ forge: 'github', account: true }])
  })
})

/** An `EventSource` the test sends events through, as the server would. */
class FakeEventSource implements EventSourceLike {
  readyState = 0
  closed = false
  private readonly listeners = new Map<string, ((event: Event) => void)[]>()

  constructor(readonly url: string) {}

  addEventListener(type: string, listener: (event: Event) => void) {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), listener])
  }

  close() {
    this.readyState = 2
    this.closed = true
  }

  /** An event of the server's, the id of the last event with one given as the browser gives it. */
  send(type: string, data = '{}', lastEventId = '') {
    this.readyState = 1
    this.dispatch(new MessageEvent(type, { data, lastEventId }))
  }

  /** A connection dropped, which the browser makes again, or one it has stopped trying. */
  fail(givenUp: boolean) {
    this.readyState = givenUp ? 2 : 0
    this.dispatch(new Event('error'))
  }

  private dispatch(event: Event) {
    for (const listener of this.listeners.get(event.type) ?? []) listener(event)
  }
}

/** A gateway whose event sources the test holds, and a follower recording what it is told. */
function following() {
  const opened: FakeEventSource[] = []
  const api = httpGateway('/api', () => Promise.reject(new Error('no fetch')), (url) => {
    const events = new FakeEventSource(url)
    opened.push(events)
    return events
  })
  const told: string[] = []
  const follower: LogFollower = {
    onReady: () => told.push('ready'),
    onLine: (line, cursor) => told.push(`line ${line.text} at ${cursor}`),
    onInterrupted: () => told.push('interrupted'),
    onEnded: () => told.push('ended'),
    onUnavailable: () => told.push('unavailable'),
  }
  return { api, opened, told, follower }
}

describe('httpGateway following a log', () => {
  const listening: LogLine = { stream: 'stdout', text: 'Listening for Jobs', time: '2026-11-10T07:07:20.123Z' }

  it('follows a runner’s log as server-sent events, from its latest lines or after where it got to', () => {
    const { api, opened, follower } = following()

    api.followRunnerLogs('a/b', { lines: 1000 }, follower)
    api.followRunnerLogs('a/b', { lines: 1000, after: '2026-11-10T07:07:20.123456789Z/2' }, follower)

    expect(opened.map((events) => events.url)).toEqual([
      '/api/runners/a%2Fb/logs/stream?lines=1000',
      '/api/runners/a%2Fb/logs/stream?lines=1000&after=2026-11-10T07%3A07%3A20.123456789Z%2F2',
    ])
  })

  it('tells each line, with where its reader got to, until the runner stops', () => {
    const { api, opened, told, follower } = following()
    api.followRunnerLogs('a', { lines: 200 }, follower)
    const events = opened[0]!

    events.send('ready')
    events.send('line', JSON.stringify(listening), '2026-11-10T07:07:20.123456789Z')
    events.send('line', JSON.stringify({ ...listening, text: 'no time', time: null }), '2026-11-10T07:07:20.123456789Z')
    events.send('line', JSON.stringify({ ...listening, text: 'first' }))
    events.send('end', '{"reason":"stopped"}')

    expect(told).toEqual([
      'ready',
      'line Listening for Jobs at 2026-11-10T07:07:20.123456789Z',
      'line no time at 2026-11-10T07:07:20.123456789Z',
      'line first at null',
      'ended',
    ])
    expect(events.closed).toBe(true)
  })

  it('tells a dropped connection from a log that cannot be followed at all', () => {
    const { api, opened, told, follower } = following()
    api.followRunnerLogs('a', { lines: 200 }, follower)
    const events = opened[0]!

    events.send('ready')
    events.fail(false)
    events.send('ready')
    events.fail(true)
    events.send('line', JSON.stringify(listening), '1')

    expect(told).toEqual(['ready', 'interrupted', 'ready', 'unavailable'])
  })

  it('stops following when told, hearing nothing more', () => {
    const { api, opened, told, follower } = following()

    const stop = api.followRunnerLogs('a', { lines: 200 }, follower)
    stop()
    opened[0]!.send('ready')

    expect(opened[0]!.closed).toBe(true)
    expect(told).toEqual([])
  })

  it('downloads a runner’s whole log from its own path', () => {
    expect(httpGateway('/api').runnerLogDownloadUrl('a/b')).toBe('/api/runners/a%2Fb/logs/download')
  })
})
