import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope, nextTick } from 'vue'

import { GatewayError } from '../core/gateway'
import type { Runner, RunnerImage } from '../core/runner'
import { aRunner, FakeGateway } from '../testing/fakeGateway'
import { useRunners } from './useRunners'

/** The panel's state over `gateway`, loaded, in a scope the test ends. */
async function loaded(gateway: FakeGateway) {
  const scope = effectScope()
  const state = scope.run(() => useRunners(gateway, 1_000))!
  await flushPromises()
  return { state, scope }
}

const names = (runners: Runner[]) => runners.map((runner) => runner.name)

describe('useRunners', () => {
  beforeEach(() => vi.useFakeTimers())
  afterEach(() => vi.useRealTimers())

  it('loads the runners and the images', async () => {
    const gateway = new FakeGateway([aRunner({ name: 'builder' })])

    const { state, scope } = await loaded(gateway)

    expect(state.loading.value).toBe(false)
    expect(names(state.shown.value)).toEqual(['builder'])
    expect(state.images.value.map((image) => image.key)).toEqual(['github-official'])
    scope.stop()
  })

  it('shows the runners the filters match, and keeps every runner for the rest', async () => {
    const gateway = new FakeGateway([
      aRunner({ name: 'mine', owner: 'otsobide' }),
      aRunner({ name: 'theirs', owner: 'acme', url: 'https://github.com/acme/site' }),
    ])
    const { state, scope } = await loaded(gateway)

    state.filters.owner = 'acme'
    await flushPromises()

    expect(names(state.shown.value)).toEqual(['theirs'])
    expect(names(state.all.value)).toEqual(['mine', 'theirs'])
    expect(gateway.calls).toContain('list owner=acme')
    scope.stop()
  })

  it('asks for the runners again every so often, until its scope ends', async () => {
    const gateway = new FakeGateway()
    const { scope } = await loaded(gateway)
    const asked = () => gateway.calls.filter((call) => call === 'list').length

    await vi.advanceTimersByTimeAsync(3_000)
    expect(asked()).toBe(4)

    scope.stop()
    await vi.advanceTimersByTimeAsync(3_000)
    expect(asked()).toBe(4)
  })

  it('keeps only the latest answer when the filters change while one is on its way', async () => {
    const gateway = new FakeGateway([aRunner({ name: 'running' }), aRunner({ name: 'stopped', status: 'exited' })])
    const { state, scope } = await loaded(gateway)
    let release: () => void = () => {}
    const slow = new Promise<void>((resolve) => (release = resolve))
    const listRunners = gateway.listRunners.bind(gateway)
    gateway.listRunners = async (filters) => {
      const answer = await listRunners(filters)
      if (filters?.status === 'running') await slow
      return answer
    }

    state.filters.status = 'running'
    await nextTick()
    state.filters.status = 'exited'
    await flushPromises()
    release()
    await flushPromises()

    expect(names(state.shown.value)).toEqual(['stopped'])
    scope.stop()
  })

  it('says why the runners could not be loaded, until they can be again', async () => {
    const gateway = new FakeGateway()
    gateway.failWith = new GatewayError('The panel’s server cannot be reached.', null, null)

    const { state, scope } = await loaded(gateway)
    expect(state.loadError.value?.message).toBe('The panel’s server cannot be reached.')

    await state.refresh()
    expect(state.loadError.value).toBeNull()
    scope.stop()
  })

  it('stops, starts and deletes a runner, then asks for the runners again', async () => {
    const runner = aRunner({ name: 'builder' })
    const gateway = new FakeGateway([runner])
    const { state, scope } = await loaded(gateway)

    await state.stop(runner)
    expect(state.shown.value[0]?.status).toBe('exited')
    await state.start(runner)
    expect(state.shown.value[0]?.status).toBe('running')
    await state.remove(runner)
    expect(state.shown.value).toEqual([])

    const loading = (call: string) => call.startsWith('list') || call === 'images' || call === 'forges'
    expect(gateway.calls.filter((call) => !loading(call))).toEqual([
      `stop ${runner.id}`,
      `start ${runner.id}`,
      `delete ${runner.id}`,
    ])
    scope.stop()
  })

  it('marks a runner busy while something is done to it', async () => {
    const runner = aRunner()
    const { state, scope } = await loaded(new FakeGateway([runner]))

    const stopping = state.stop(runner)
    expect(state.busy.has(runner.id)).toBe(true)
    await stopping
    expect(state.busy.has(runner.id)).toBe(false)
    scope.stop()
  })

  it('says why something done to a runner failed, until dismissed', async () => {
    const runner = aRunner()
    const gateway = new FakeGateway([runner])
    const { state, scope } = await loaded(gateway)
    gateway.failWith = new GatewayError('the container engine failed: conflict', 502, null)

    await state.stop(runner)
    expect(state.notice.value).toBe('the container engine failed: conflict')

    state.dismissNotice()
    expect(state.notice.value).toBeNull()
    scope.stop()
  })

  it('creates a runner and shows it', async () => {
    const gateway = new FakeGateway()
    const { state, scope } = await loaded(gateway)

    await state.create({
      url: 'https://github.com/otsobide/mindweaver',
      name: 'new-one',
      token: 'AESOHC2S',
      labels: [],
      lifecycle: 'persistent',
    })

    expect(names(state.shown.value)).toEqual(['new-one'])
    scope.stop()
  })

  it('lets a runner that could not be created fail, for the form to say why', async () => {
    const gateway = new FakeGateway()
    const { state, scope } = await loaded(gateway)
    gateway.failWith = new GatewayError('a runner named builder already serves …', 409, 'runner name')

    await expect(
      state.create({ url: 'https://github.com/o/r', name: 'builder', token: 't', labels: [], lifecycle: 'persistent' }),
    ).rejects.toMatchObject({ field: 'runner name' })
    scope.stop()
  })

  it('forgets a repository chosen for an owner no longer chosen', async () => {
    const gateway = new FakeGateway([
      aRunner({ owner: 'otsobide', repository: 'mindweaver' }),
      aRunner({ owner: 'acme', repository: 'site', url: 'https://github.com/acme/site' }),
    ])
    const { state, scope } = await loaded(gateway)
    state.filters.owner = 'otsobide'
    state.filters.repository = 'mindweaver'
    await flushPromises()

    state.filters.owner = 'acme'
    await flushPromises()

    expect(state.filters.repository).toBe('')
    scope.stop()
  })

  it('clears every filter at once', async () => {
    const { state, scope } = await loaded(new FakeGateway())
    state.filters.owner = 'otsobide'
    state.filters.q = 'build'

    state.clearFilters()

    expect({ ...state.filters }).toEqual({ owner: '', repository: '', scope: '', status: '', label: '', q: '' })
    scope.stop()
  })

  it('knows whether the panel has an account on GitHub', async () => {
    const without = new FakeGateway()
    const withAccount = new FakeGateway()
    withAccount.account = true

    const none = await loaded(without)
    const one = await loaded(withAccount)

    expect(none.state.account.value).toBe(false)
    expect(one.state.account.value).toBe(true)
    expect(withAccount.calls).toContain('forges')
    none.scope.stop()
    one.scope.stop()
  })

  it('takes the panel for one without an account when it cannot be asked, and says nothing of it', async () => {
    const gateway = new FakeGateway()
    gateway.account = true
    gateway.listForges = async () => {
      throw new GatewayError('there is no such endpoint', 404, null)
    }

    const { state, scope } = await loaded(gateway)

    expect(state.account.value).toBe(false)
    expect(state.loadError.value).toBeNull()
    scope.stop()
  })

  describe('while an image is being pulled', () => {
    /** The panel's state over a gateway whose one image Docker does not have, asking for images every 200 ms. */
    async function withoutTheImage() {
      const gateway = new FakeGateway()
      const image = gateway.images[0]!
      image.present = false
      const scope = effectScope()
      const state = scope.run(() => useRunners(gateway, 60_000, 200))!
      await flushPromises()
      const asked = () => gateway.calls.filter((call) => call === 'images').length
      return { gateway, image, state, scope, asked }
    }

    it('asks for the images once, and not again while none is being pulled', async () => {
      const { state, scope, asked } = await withoutTheImage()

      await vi.advanceTimersByTimeAsync(2_000)

      expect(asked()).toBe(1)
      expect(state.images.value[0]).toMatchObject({ present: false, pull: null })
      scope.stop()
    })

    it('keeps the image current until its pull has ended, and answers it as it then is', async () => {
      const { gateway, image, state, scope, asked } = await withoutTheImage()
      let pulled: RunnerImage | undefined

      void state.pullImage('github-official').then((answered) => (pulled = answered))
      await flushPromises()
      expect(gateway.calls).toContain('pull github-official')
      expect(state.images.value[0]?.pull).toEqual({ status: 'pulling', progress: null })

      image.pull = { status: 'pulling', progress: 42 }
      await vi.advanceTimersByTimeAsync(200)
      expect(state.images.value[0]?.pull).toEqual({ status: 'pulling', progress: 42 })
      expect(pulled).toBeUndefined()

      Object.assign(image, { present: true, pull: null })
      await vi.advanceTimersByTimeAsync(200)
      expect(pulled).toMatchObject({ key: 'github-official', present: true, pull: null })
      expect(state.images.value[0]).toMatchObject({ present: true, pull: null })

      const askedByThen = asked()
      await vi.advanceTimersByTimeAsync(2_000)
      expect(asked()).toBe(askedByThen)
      scope.stop()
    })

    it('answers an image whose pull failed with why', async () => {
      const { image, state, scope } = await withoutTheImage()

      const pulling = state.pullImage('github-official')
      await flushPromises()
      image.pull = { status: 'failed', error: 'the image could not be pulled: denied' }
      await vi.advanceTimersByTimeAsync(200)

      await expect(pulling).resolves.toMatchObject({
        present: false,
        pull: { status: 'failed', error: 'the image could not be pulled: denied' },
      })
      scope.stop()
    })

    it('lets a pull that cannot be asked for fail, for the form to say why', async () => {
      const { gateway, state, scope, asked } = await withoutTheImage()
      gateway.failWith = new GatewayError('the container engine cannot be reached: no socket', 503, null)

      await expect(state.pullImage('github-official')).rejects.toMatchObject({ status: 503 })

      await vi.advanceTimersByTimeAsync(2_000)
      expect(asked()).toBe(1)
      scope.stop()
    })

    it('follows a pull that was under way before the panel was opened', async () => {
      const gateway = new FakeGateway()
      const image = gateway.images[0]!
      Object.assign(image, { present: false, pull: { status: 'pulling', progress: 10 } })
      const scope = effectScope()
      const state = scope.run(() => useRunners(gateway, 60_000, 200))!
      await flushPromises()

      image.pull = { status: 'pulling', progress: 60 }
      await vi.advanceTimersByTimeAsync(200)

      expect(state.images.value[0]?.pull).toEqual({ status: 'pulling', progress: 60 })
      scope.stop()
    })

    it('does not take an answer sent for before the pull for how the pull ended', async () => {
      const { gateway, state, scope } = await withoutTheImage()
      let answerLate: () => void = () => {}
      const listImages = gateway.listImages.bind(gateway)
      gateway.listImages = async () => {
        const before = await listImages()
        await new Promise<void>((resolve) => (answerLate = resolve))
        return before
      }
      let pulled: RunnerImage | undefined

      void state.refreshImages()
      await flushPromises()
      gateway.listImages = listImages
      void state.pullImage('github-official').then((answered) => (pulled = answered))
      await flushPromises()
      answerLate()
      await flushPromises()

      expect(pulled).toBeUndefined()
      expect(state.images.value[0]?.pull).toEqual({ status: 'pulling', progress: null })
      scope.stop()
    })

    it('keeps asking while the server cannot be reached, and no longer once its scope has ended', async () => {
      const { gateway, image, state, scope, asked } = await withoutTheImage()
      let pulled: RunnerImage | undefined
      void state.pullImage('github-official').then((answered) => (pulled = answered))
      await flushPromises()

      gateway.failWith = new GatewayError('The panel’s server cannot be reached.', null, null)
      await vi.advanceTimersByTimeAsync(200)
      expect(state.loadError.value?.message).toBe('The panel’s server cannot be reached.')
      expect(pulled).toBeUndefined()

      Object.assign(image, { present: true, pull: { status: 'pulling', progress: 90 } })
      await vi.advanceTimersByTimeAsync(200)
      expect(state.images.value[0]?.pull).toEqual({ status: 'pulling', progress: 90 })

      scope.stop()
      const askedByThen = asked()
      await vi.advanceTimersByTimeAsync(2_000)
      expect(asked()).toBe(askedByThen)
    })
  })
})
