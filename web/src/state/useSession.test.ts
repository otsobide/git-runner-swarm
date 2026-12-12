import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope } from 'vue'

import { GatewayError } from '../core/gateway'
import { FakeGateway } from '../testing/fakeGateway'
import { useSession } from './useSession'

/** The session over `gateway`, asked for, in a scope the test ends. */
async function asked(gateway: FakeGateway) {
  const scope = effectScope()
  const state = scope.run(() => useSession(gateway, 1_000))!
  await flushPromises()
  return { state, scope }
}

/** A gateway to a panel that asks for a password. */
function locked(): FakeGateway {
  const gateway = new FakeGateway()
  gateway.password = 'correct horse'
  return gateway
}

describe('useSession', () => {
  beforeEach(() => vi.useFakeTimers())
  afterEach(() => vi.useRealTimers())

  it('knows nothing of the session until the server has said', async () => {
    const scope = effectScope()
    const state = scope.run(() => useSession(new FakeGateway()))!

    expect(state.session.value).toBeNull()
    await flushPromises()
    expect(state.session.value).not.toBeNull()
    scope.stop()
  })

  it('lets anyone in to a panel that asks for no password', async () => {
    const { state, scope } = await asked(new FakeGateway())

    expect(state.session.value).toEqual({ login: false, authenticated: true })
    scope.stop()
  })

  it('finds a panel that asks for a password, and nobody logged in', async () => {
    const { state, scope } = await asked(locked())

    expect(state.session.value).toEqual({ login: true, authenticated: false })
    expect(state.ended.value).toBe(false)
    scope.stop()
  })

  it('finds this browser still logged in', async () => {
    const gateway = locked()
    gateway.loggedIn = true

    const { state, scope } = await asked(gateway)

    expect(state.session.value).toEqual({ login: true, authenticated: true })
    scope.stop()
  })

  it('logs in with the password', async () => {
    const gateway = locked()
    const { state, scope } = await asked(gateway)

    await state.logIn('correct horse')

    expect(state.session.value).toEqual({ login: true, authenticated: true })
    expect(gateway.loggedIn).toBe(true)
    scope.stop()
  })

  it('lets a wrong password fail, for the form to say why, and logs nobody in', async () => {
    const { state, scope } = await asked(locked())

    await expect(state.logIn('correct horsf')).rejects.toMatchObject({
      status: 401,
      message: 'that is not the panel\'s password',
    })

    expect(state.session.value).toEqual({ login: true, authenticated: false })
    scope.stop()
  })

  it('logs out', async () => {
    const gateway = locked()
    gateway.loggedIn = true
    const { state, scope } = await asked(gateway)

    await state.logOut()

    expect(state.session.value).toEqual({ login: true, authenticated: false })
    expect(state.ended.value).toBe(false)
    expect(gateway.loggedIn).toBe(false)
    scope.stop()
  })

  it('stays logged in when logging out fails', async () => {
    const gateway = locked()
    gateway.loggedIn = true
    const { state, scope } = await asked(gateway)
    gateway.failWith = new GatewayError('The panel’s server cannot be reached.', null, null)

    await expect(state.logOut()).rejects.toMatchObject({ status: null })

    expect(state.session.value).toEqual({ login: true, authenticated: true })
    scope.stop()
  })

  it('takes a session for ended when told so, until logged in again', async () => {
    const gateway = locked()
    gateway.loggedIn = true
    const { state, scope } = await asked(gateway)

    state.end()
    state.end()

    expect(state.session.value).toEqual({ login: true, authenticated: false })
    expect(state.ended.value).toBe(true)

    await state.logIn('correct horse')
    expect(state.ended.value).toBe(false)
    scope.stop()
  })

  it('takes logging out for no session ending, whatever is refused afterwards', async () => {
    const gateway = locked()
    gateway.loggedIn = true
    const { state, scope } = await asked(gateway)

    await state.logOut()
    state.end()

    expect(state.ended.value).toBe(false)
    scope.stop()
  })

  it('says why the session could not be asked for, and asks again until it can', async () => {
    const gateway = locked()
    gateway.failWith = new GatewayError('The panel’s server cannot be reached.', null, null)

    const { state, scope } = await asked(gateway)
    expect(state.session.value).toBeNull()
    expect(state.error.value?.message).toBe('The panel’s server cannot be reached.')

    await vi.advanceTimersByTimeAsync(1_000)
    expect(state.session.value).toEqual({ login: true, authenticated: false })
    expect(state.error.value).toBeNull()

    await vi.advanceTimersByTimeAsync(5_000)
    expect(gateway.calls).toEqual(['session', 'session'])
    scope.stop()
  })

  it('asks no more once its scope has ended', async () => {
    const gateway = new FakeGateway()
    gateway.failWith = new GatewayError('The panel’s server cannot be reached.', null, null)
    const { scope } = await asked(gateway)

    scope.stop()
    await vi.advanceTimersByTimeAsync(5_000)

    expect(gateway.calls).toEqual(['session'])
  })
})
