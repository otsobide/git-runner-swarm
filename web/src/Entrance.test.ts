import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { GatewayError } from './core/gateway'
import Entrance from './Entrance.vue'
import { POLL_EVERY_MS } from './state/useRunners'
import { aRunner, FakeGateway } from './testing/fakeGateway'

const mounted: ReturnType<typeof mount>[] = []

async function entrance(gateway: FakeGateway) {
  const wrapper = mount(Entrance, { props: { gateway }, attachTo: document.body })
  mounted.push(wrapper)
  await flushPromises()
  return wrapper
}

/** A gateway to a panel that asks for a password, and has one runner. */
function locked(): FakeGateway {
  const gateway = new FakeGateway([aRunner({ name: 'builder' })])
  gateway.password = 'correct horse'
  return gateway
}

const runners = (wrapper: Awaited<ReturnType<typeof entrance>>) => wrapper.findAll('h3').map((name) => name.text())

afterEach(() => {
  for (const wrapper of mounted.splice(0)) wrapper.unmount()
})

describe('Entrance', () => {
  it('shows the panel at once when it asks for no password', async () => {
    const wrapper = await entrance(new FakeGateway([aRunner({ name: 'builder' })]))

    expect(runners(wrapper)).toEqual(['builder'])
    expect(wrapper.find('input[type="password"]').exists()).toBe(false)
  })

  it('shows the login form in the panel’s place when it asks for one, and asks the API nothing else', async () => {
    const gateway = locked()

    const wrapper = await entrance(gateway)

    expect(wrapper.find('h1').text()).toBe('git-runner-swarm')
    expect(wrapper.find('h2').text()).toBe('Log in')
    expect(runners(wrapper)).toEqual([])
    expect(wrapper.find('[role="alert"]').exists()).toBe(false)
    expect(gateway.calls).toEqual(['session'])
  })

  it('shows the panel to a browser already logged in', async () => {
    const gateway = locked()
    gateway.loggedIn = true

    const wrapper = await entrance(gateway)

    expect(runners(wrapper)).toEqual(['builder'])
  })

  it('shows the panel in the form’s place once logged in', async () => {
    const wrapper = await entrance(locked())

    await wrapper.find('input[type="password"]').setValue('correct horse')
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(wrapper.find('input[type="password"]').exists()).toBe(false)
    expect(runners(wrapper)).toEqual(['builder'])
    expect(wrapper.findAll('h1')).toHaveLength(1)
  })

  it('offers to log out of a panel that asks for a password, and of no other', async () => {
    const open = await entrance(new FakeGateway())
    const gateway = locked()
    gateway.loggedIn = true
    const closed = await entrance(gateway)

    const buttons = (wrapper: typeof open) => wrapper.findAll('button').map((button) => button.text())
    expect(buttons(open)).not.toContain('Log out')
    expect(buttons(closed)).toContain('Log out')
  })

  it('shows the login form in the panel’s place once logged out', async () => {
    const gateway = locked()
    gateway.loggedIn = true
    const wrapper = await entrance(gateway)

    await wrapper
      .findAll('button')
      .find((button) => button.text() === 'Log out')!
      .trigger('click')
    await flushPromises()

    expect(gateway.loggedIn).toBe(false)
    expect(wrapper.find('h2').text()).toBe('Log in')
    expect(runners(wrapper)).toEqual([])
    // Logged out, not found logged out: nothing ended on its own.
    expect(wrapper.find('[role="status"]').exists()).toBe(false)
  })

  describe('when the server does not answer', () => {
    beforeEach(() => vi.useFakeTimers())
    afterEach(() => vi.useRealTimers())

    it('says so, keeps asking, and goes on once it answers', async () => {
      const gateway = locked()
      gateway.failWith = new GatewayError('The panel’s server cannot be reached. Check that it is running.', null, null)

      const wrapper = await entrance(gateway)
      expect(wrapper.find('[role="alert"]').text()).toBe(
        'The panel’s server cannot be reached. Check that it is running. The panel keeps trying every few seconds.',
      )
      expect(wrapper.find('input[type="password"]').exists()).toBe(false)

      await vi.advanceTimersByTimeAsync(POLL_EVERY_MS)
      expect(wrapper.find('[role="alert"]').exists()).toBe(false)
      expect(wrapper.find('h2').text()).toBe('Log in')
    })
  })
})
