// @vitest-environment node
/**
 * The HTTP gateway against the real API: the panel's types held to the
 * JSON the backend actually answers, which the unit tests, answering
 * what the types say, cannot catch drifting.
 *
 * Runs against the server at `GRS_API` (`http://127.0.0.1:8080/api`, say)
 * and is skipped without one: `GRS_API=… npm run test:contract`. Every
 * runner it creates is of an owner of its own, and deleted at the end.
 */
import { afterAll, describe, expect, it } from 'vitest'

import { GatewayError, type LogCursor } from '../core/gateway'
import type { LogLine, NewRunner, Runner, RunnerImage } from '../core/runner'
import { type EventSourceLike, httpGateway } from './httpGateway'

declare const process: { env: Record<string, string | undefined> }

const api = process.env.GRS_API
const owner = `contract-${Math.random().toString(36).slice(2, 10)}`

/** Fails unless `value` has exactly the shape of a `Runner`. */
function expectRunner(value: Runner) {
  expect(Object.keys(value).sort()).toEqual(
    [
      'id',
      'forge',
      'url',
      'owner',
      'repository',
      'scope',
      'name',
      'labels',
      'lifecycle',
      'cpus',
      'memory',
      'host_docker',
      'host_gpu',
      'image',
      'status',
      'exit_code',
      'registration_failed',
      'created_at',
      'busy',
      'job',
      'replace',
      'github',
      'docker',
    ].sort(),
  )
  expect(value.id).toMatch(/^[0-9a-f-]{36}$/)
  expect(value.forge).toBe('github')
  expect(['owner', 'repository']).toContain(value.scope)
  expect(value.repository === null || typeof value.repository === 'string').toBe(true)
  expect(value.labels.every((label) => typeof label === 'string')).toBe(true)
  expect(['persistent', 'ephemeral']).toContain(value.lifecycle)
  expect(value.cpus === null || typeof value.cpus === 'string').toBe(true)
  expect(value.memory === null || typeof value.memory === 'string').toBe(true)
  expect(typeof value.host_docker).toBe('boolean')
  expect(typeof value.host_gpu).toBe('boolean')
  expect(['created', 'running', 'restarting', 'paused', 'exited', 'dead']).toContain(value.status)
  expect(value.exit_code === null || Number.isInteger(value.exit_code)).toBe(true)
  expect(typeof value.registration_failed).toBe('boolean')
  expect(Number.isInteger(value.created_at)).toBe(true)
  expect(typeof value.busy).toBe('boolean')
  expect(value.job === null || (typeof value.job === 'string' && value.job !== '')).toBe(true)
  // A job is named only of a runner that is running one, and only a running runner runs one.
  expect(value.job === null || value.busy).toBe(true)
  expect(!value.busy || value.status === 'running').toBe(true)
  expect(typeof value.replace).toBe('boolean')
  if (value.github !== null) {
    expect(Object.keys(value.github).sort()).toEqual(['busy', 'status'])
    expect(['online', 'offline', 'unregistered']).toContain(value.github.status)
    expect(typeof value.github.busy).toBe('boolean')
  }
  expect(['none', 'own', 'host']).toContain(value.docker)
  expect(value.host_docker).toBe(value.docker === 'host')
}

function expectImage(value: RunnerImage) {
  expect(Object.keys(value).sort()).toEqual(['description', 'forge', 'image', 'key', 'present', 'pull'])
  for (const field of ['description', 'forge', 'image', 'key'] as const) expect(typeof value[field]).toBe('string')
  expect(typeof value.present).toBe('boolean')
  const pull = value.pull
  if (pull === null) return
  if (pull.status === 'pulling') {
    expect(Object.keys(pull).sort()).toEqual(['progress', 'status'])
    expect(pull.progress === null || (Number.isInteger(pull.progress) && pull.progress >= 0 && pull.progress <= 100)).toBe(true)
  } else {
    expect(pull.status).toBe('failed')
    expect(Object.keys(pull).sort()).toEqual(['error', 'status'])
    expect(typeof pull.error).toBe('string')
  }
}

/**
 * An `EventSource` over `fetch`, as Node has none: as much of one as reads
 * a stream of events to its end, enough for a log that ends.
 */
function eventsOverFetch(url: string): EventSourceLike {
  const listeners = new Map<string, ((event: Event) => void)[]>()
  const reading = new AbortController()
  const events = {
    readyState: 0,
    addEventListener(type: string, listener: (event: Event) => void) {
      listeners.set(type, [...(listeners.get(type) ?? []), listener])
    },
    close() {
      events.readyState = 2
      reading.abort()
    },
  }
  const dispatch = (event: Event) => listeners.get(event.type)?.forEach((listener) => listener(event))
  const dropped = (givenUp: boolean) => {
    if (events.readyState === 2) return
    events.readyState = givenUp ? 2 : 0
    dispatch(new Event('error'))
  }

  void (async () => {
    const response = await fetch(url, { signal: reading.signal })
    if (!response.ok || !response.headers.get('content-type')?.startsWith('text/event-stream')) return dropped(true)
    events.readyState = 1
    const decoder = new TextDecoder()
    let read = ''
    let lastEventId = ''
    for await (const chunk of response.body!) {
      read += decoder.decode(chunk, { stream: true })
      for (let end = read.indexOf('\n\n'); end >= 0; end = read.indexOf('\n\n')) {
        const fields = read.slice(0, end).split('\n')
        read = read.slice(end + 2)
        let type = 'message'
        const data: string[] = []
        for (const field of fields) {
          const [name, value] = [field.slice(0, field.indexOf(':')), field.slice(field.indexOf(':') + 1).replace(/^ /, '')]
          if (name === 'event') type = value
          if (name === 'data') data.push(value)
          if (name === 'id') lastEventId = value
        }
        if (data.length > 0) dispatch(new MessageEvent(type, { data: data.join('\n'), lastEventId }))
      }
    }
    dropped(false)
  })().catch(() => dropped(false))
  return events
}

describe.skipIf(api === undefined)('httpGateway against the API', () => {
  const gateway = httpGateway(api)
  const created: string[] = []

  async function create(name: string, overrides: Partial<NewRunner> = {}): Promise<Runner> {
    const runner = await gateway.createRunner({
      url: `https://github.com/${owner}/repository`,
      name,
      token: 'CONTRACTTESTTOKEN',
      labels: ['contract'],
      lifecycle: 'persistent',
      ...overrides,
    })
    created.push(runner.id)
    return runner
  }

  afterAll(async () => {
    for (const id of created) await gateway.deleteRunner(id).catch(() => {})
  })

  it('lists the images in the shape the panel reads', async () => {
    const images = await gateway.listImages()

    expect(images.length).toBeGreaterThan(0)
    images.forEach(expectImage)
  })

  it('creates a runner in the shape the panel reads, and lists it', async () => {
    const runner = await create('shape')

    expectRunner(runner)
    expect(runner).toMatchObject({ owner, repository: 'repository', scope: 'repository', labels: ['contract'] })
    const listed = await gateway.listRunners({ owner })
    listed.forEach(expectRunner)
    expect(listed.map((runner) => runner.name)).toContain('shape')
  })

  it('creates a runner serving an owner, with no repository', async () => {
    const runner = await create('owner-wide', { url: `https://github.com/${owner}`, lifecycle: 'ephemeral' })

    expect(runner).toMatchObject({ repository: null, scope: 'owner', lifecycle: 'ephemeral' })
  })

  it('creates a runner limited as asked, answering its limits as the panel reads them', async () => {
    const runner = await create('limited', { cpus: '0.5', memory: '512m' })

    expectRunner(runner)
    expect(runner).toMatchObject({ cpus: '0.5', memory: '512m' })
  })

  it('creates a runner given the host’s Docker, answering that it is', async () => {
    const given = await create('given-docker', { docker: 'host' })
    const isolated = await create('isolated')

    expectRunner(given)
    expect(given.docker).toBe('host')
    expect(isolated.docker).toBe('none')
  })

  // Against Docker, this starts an engine beside the runner, which takes a moment.
  it('creates a runner given a Docker of its own, answering that it is', { timeout: 120_000 }, async () => {
    const given = await create('own-docker', { docker: 'own' })

    expectRunner(given)
    expect(given.docker).toBe('own')
    expect((await gateway.listRunners({ owner })).find((runner) => runner.id === given.id)?.docker).toBe('own')
  })

  it('creates a runner given the host’s GPUs, answering that it is', async () => {
    const given = await create('given-gpus', { host_gpu: true })
    const without = await create('without-gpus')

    expect(given.host_gpu).toBe(true)
    expect(without.host_gpu).toBe(false)
  })

  it('reads a runner’s log in the shape the panel reads', async () => {
    const runner = await create('logged')

    const lines = await gateway.runnerLogs(runner.id, 50)

    expect(Array.isArray(lines)).toBe(true)
    expect(lines.length).toBeLessThanOrEqual(50)
    for (const line of lines) {
      expect(Object.keys(line).sort()).toEqual(['stream', 'text', 'time'])
      expect(['stdout', 'stderr']).toContain(line.stream)
      expect(typeof line.text).toBe('string')
      expect(line.time === null || /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/.test(line.time)).toBe(true)
    }
  })

  it('follows a runner’s log in the shape the panel reads, to its end once the runner stops', async () => {
    const runner = await create('followed')
    await gateway.stopRunner(runner.id)
    const following = httpGateway(api, undefined, eventsOverFetch)

    const told = await new Promise<{ ready: boolean; lines: [LogLine, LogCursor | null][] }>((resolve, reject) => {
      const told = { ready: false, lines: [] as [LogLine, LogCursor | null][] }
      following.followRunnerLogs(
        runner.id,
        { lines: 50 },
        {
          onReady: () => (told.ready = true),
          onLine: (line, cursor) => told.lines.push([line, cursor]),
          onInterrupted: () => reject(new Error('the connection dropped')),
          onEnded: () => resolve(told),
          onUnavailable: () => reject(new Error('the log cannot be followed')),
        },
      )
    })

    expect(told.ready).toBe(true)
    expect(told.lines.length).toBeLessThanOrEqual(50)
    for (const [line, cursor] of told.lines) {
      expect(Object.keys(line).sort()).toEqual(['stream', 'text', 'time'])
      expect(['stdout', 'stderr']).toContain(line.stream)
      expect(typeof line.text).toBe('string')
      if (line.time !== null) expect(cursor).toMatch(/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{9}Z(\/\d+)?$/)
    }
  })

  it('downloads a runner’s whole log as a file named after it', async () => {
    const runner = await create('downloaded')

    const response = await fetch(gateway.runnerLogDownloadUrl(runner.id))

    expect(response.status).toBe(200)
    expect(response.headers.get('content-type')).toBe('text/plain; charset=utf-8')
    expect(response.headers.get('content-disposition')).toBe('attachment; filename="downloaded.log"')
    expect(typeof (await response.text())).toBe('string')
  })

  it('stops and starts a runner, answering it in its new state', async () => {
    const runner = await create('lifecycle')

    const stopped = await gateway.stopRunner(runner.id)
    const started = await gateway.startRunner(runner.id)

    expectRunner(stopped)
    expect(stopped.status).toBe('exited')
    expect(Number.isInteger(stopped.exit_code)).toBe(true)
    expect(['running', 'restarting']).toContain(started.status)
  })

  it('deletes a runner, which is then listed no more', async () => {
    const runner = await create('deleted')

    await expect(gateway.deleteRunner(runner.id)).resolves.toBeUndefined()

    expect((await gateway.listRunners({ owner })).map((runner) => runner.id)).not.toContain(runner.id)
  })

  it('fails with the field the API blames for a value it refuses', async () => {
    const error = await create('refused', { url: 'github.com/nowhere' }).catch((error: unknown) => error)

    expect(error).toBeInstanceOf(GatewayError)
    expect(error).toMatchObject({ status: 422, field: 'URL' })
  })

  it('fails with a conflict for a name taken in the scope', async () => {
    await create('taken')

    await expect(create('TAKEN')).rejects.toMatchObject({ status: 409, field: 'runner name' })
  })

  it('fails with not found for a runner that is not there', async () => {
    await expect(gateway.stopRunner('67e55044-10b1-426f-9247-bb680e5fe0c8')).rejects.toMatchObject({ status: 404 })
  })

  // The panel these tests are given asks for no password, or its runners
  // could not be asked for above: a panel that asks for one is held to
  // the same shapes by the end-to-end tests, in a browser that keeps its
  // cookie.
  it('says whether it asks for a password in the shape the panel reads', async () => {
    const session = await gateway.session()

    expect(Object.keys(session).sort()).toEqual(['authenticated', 'login'])
    expect(session).toEqual({ login: false, authenticated: true })
  })

  it('logs in and out of a panel that asks for no password, answering nothing', async () => {
    await expect(gateway.logIn('whatever is typed')).resolves.toBeUndefined()
    await expect(gateway.logOut()).resolves.toBeUndefined()
  })

  it('says whether the panel has an account on each forge, in the shape the panel reads', async () => {
    const forges = await gateway.listForges()

    expect(forges.map((forge) => forge.forge)).toEqual(['github'])
    for (const forge of forges) {
      expect(Object.keys(forge).sort()).toEqual(['account', 'forge'])
      expect(typeof forge.account).toBe('boolean')
    }
  })

  it('takes a runner without a token only with an account, blaming the token without one', async () => {
    const account = (await gateway.listForges()).some((forge) => forge.forge === 'github' && forge.account)

    const asked = create('tokenless', { token: '' })

    if (account) {
      expectRunner(await asked)
    } else {
      await expect(asked).rejects.toMatchObject({ status: 422, field: 'registration token' })
    }
  })

  it('fails with the replacement to blame for a runner that takes job after job asked to be replaced', async () => {
    await expect(create('never-done', { replace: true })).rejects.toMatchObject({ status: 422, field: 'replacement' })
  })

  // No image the panel does have is pulled here: on a real Docker, that
  // would fetch gigabytes, and move the image runners are created from.
  it('fails with not found for the pull of an image the panel does not have', async () => {
    await expect(gateway.pullImage('contract-no-such-image')).rejects.toMatchObject({ status: 404, field: null })
  })
})
