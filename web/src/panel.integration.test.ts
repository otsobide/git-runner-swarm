/**
 * The panel as a person uses it: the whole of it mounted (its state,
 * every component) over the fake gateway, and driven through what is on
 * the page alone, the way someone at the panel would.
 */
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import App from './App.vue'
import { GatewayError } from './core/gateway'
import { IMAGE_POLL_EVERY_MS, POLL_EVERY_MS } from './state/useRunners'
import { aRunner, FakeGateway } from './testing/fakeGateway'

let panel: VueWrapper | null = null

async function open(gateway: FakeGateway) {
  panel = mount(App, { props: { gateway }, attachTo: document.body })
  await flushPromises()
  return panel
}

afterEach(() => {
  panel?.unmount()
  panel = null
})

function clickButton(wrapper: VueWrapper, text: string, within = wrapper.element) {
  const button = [...within.querySelectorAll('button')].find((button) => button.textContent?.trim() === text)
  if (button === undefined) throw new Error(`no ${text} button`)
  button.click()
  return flushPromises()
}

function rowOf(wrapper: VueWrapper, name: string): HTMLElement {
  const row = wrapper.findAll('li.row').find((row) => row.find('h3').text() === name)
  if (row === undefined) throw new Error(`no row for ${name}`)
  return row.element as HTMLElement
}

function racks(wrapper: VueWrapper) {
  return wrapper.findAll('section.rack').map((rack) => ({
    owner: rack.find('h2').text(),
    runners: rack.findAll('h3').map((name) => name.text()),
  }))
}

/** The field a filter's label names, as a screen reader finds it. */
function select(wrapper: VueWrapper, name: string) {
  const label = wrapper.findAll('label').find((label) => label.text() === name)
  if (label === undefined) throw new Error(`no ${name} label`)
  return wrapper.find(`[id="${label.attributes('for')}"]`)
}

const fleet = () =>
  new FakeGateway([
    aRunner({ name: 'builder', owner: 'otsobide', repository: 'mindweaver', labels: ['gpu'] }),
    aRunner({ name: 'shared', owner: 'otsobide', repository: null, scope: 'owner', url: 'https://github.com/otsobide' }),
    aRunner({ name: 'deployer', owner: 'acme', repository: 'site', url: 'https://github.com/acme/site' }),
  ])

describe('the panel', () => {
  it('stops a runner from its row, then starts it again', async () => {
    const wrapper = await open(fleet())

    await clickButton(wrapper, 'Stop', rowOf(wrapper, 'builder'))
    expect(rowOf(wrapper, 'builder').textContent).toContain('Stopped')
    expect(rowOf(wrapper, 'builder').querySelector('.lamp')?.classList).toContain('lamp--idle')
    expect(wrapper.find('.counts').text()).toBe('2 running, 1 stopped')

    await clickButton(wrapper, 'Start', rowOf(wrapper, 'builder'))
    expect(rowOf(wrapper, 'builder').textContent).toContain('Running')
  })

  it('deletes a runner once asked again, and its rack with its last runner', async () => {
    const wrapper = await open(fleet())

    await clickButton(wrapper, 'Delete', rowOf(wrapper, 'deployer'))
    expect(rowOf(wrapper, 'deployer').textContent).toContain('Delete deployer?')
    await clickButton(wrapper, 'Delete', rowOf(wrapper, 'deployer'))

    expect(racks(wrapper)).toEqual([{ owner: 'otsobide', runners: ['builder', 'shared'] }])
  })

  it('narrows the racks to one owner, offering only that owner’s repositories', async () => {
    const wrapper = await open(fleet())

    await select(wrapper, 'Owner').setValue('acme')
    await flushPromises()

    expect(racks(wrapper)).toEqual([{ owner: 'acme', runners: ['deployer'] }])
    expect(select(wrapper, 'Repository').findAll('option').map((option) => option.text())).toEqual([
      'Every repository',
      'site',
    ])
    expect(select(wrapper, 'Owner').findAll('option')).toHaveLength(3)
  })

  it('clears the filters and shows every rack again', async () => {
    const wrapper = await open(fleet())
    await select(wrapper, 'Owner').setValue('acme')
    await flushPromises()

    await clickButton(wrapper, 'Clear filters')

    expect(racks(wrapper).map((rack) => rack.owner)).toEqual(['acme', 'otsobide'])
    expect((select(wrapper, 'Owner').element as HTMLSelectElement).value).toBe('')
  })

  it('creates a runner, which joins its owner’s rack', async () => {
    const wrapper = await open(fleet())

    await clickButton(wrapper, 'New runner')
    await wrapper.find('input[type="url"]').setValue('https://github.com/acme/site')
    await wrapper.find('input[type="password"]').setValue('AESOHC2S')
    await wrapper.findAll('[role="dialog"] input[type="text"]')[0]!.setValue('tester')
    await wrapper.find('[role="dialog"] form').trigger('submit')
    await flushPromises()

    expect(wrapper.find('[role="dialog"]').exists()).toBe(false)
    expect(racks(wrapper)[0]).toEqual({ owner: 'acme', runners: ['tester', 'deployer'] })
  })

  it('creates a limited runner, and shows its limits in its row', async () => {
    const wrapper = await open(fleet())

    await clickButton(wrapper, 'New runner')
    await wrapper.find('input[type="url"]').setValue('https://github.com/acme/site')
    await wrapper.find('input[type="password"]').setValue('AESOHC2S')
    await wrapper.findAll('[role="dialog"] input[type="text"]')[0]!.setValue('small')
    await select(wrapper, 'CPUs').setValue('0.5')
    await select(wrapper, 'Memory').setValue('512m')
    await wrapper.find('[role="dialog"] form').trigger('submit')
    await flushPromises()

    expect(rowOf(wrapper, 'small').textContent).toContain('Up to 0.5 CPUs and 512 MiB of memory')
  })

  it('creates a runner given this host’s Docker, and says so in its row', async () => {
    const wrapper = await open(fleet())

    await clickButton(wrapper, 'New runner')
    await wrapper.find('input[type="url"]').setValue('https://github.com/acme/site')
    await wrapper.find('input[type="password"]').setValue('AESOHC2S')
    await wrapper.findAll('[role="dialog"] input[type="text"]')[0]!.setValue('image-builder')
    await wrapper.find('[role="dialog"] input[type="checkbox"]').setValue(true)
    await wrapper.find('[role="dialog"] form').trigger('submit')
    await flushPromises()

    expect(rowOf(wrapper, 'image-builder').textContent).toContain('Its jobs use this host’s Docker')
  })

  it('keeps what was typed when the API refuses a value, and points at it', async () => {
    const gateway = fleet()
    const wrapper = await open(gateway)
    await clickButton(wrapper, 'New runner')
    await wrapper.find('input[type="url"]').setValue('https://github.com/otsobide/mindweaver')
    await wrapper.find('input[type="password"]').setValue('AESOHC2S')
    await wrapper.findAll('[role="dialog"] input[type="text"]')[0]!.setValue('builder')
    gateway.failWith = new GatewayError(
      'a runner named builder already serves https://github.com/otsobide/mindweaver',
      409,
      'runner name',
    )

    await wrapper.find('[role="dialog"] form').trigger('submit')
    await flushPromises()

    expect(wrapper.find('[role="dialog"]').exists()).toBe(true)
    expect((wrapper.find('input[type="password"]').element as HTMLInputElement).value).toBe('AESOHC2S')
    expect(wrapper.find('[aria-invalid="true"]').element).toBe(
      wrapper.findAll('[role="dialog"] input[type="text"]')[0]!.element,
    )
  })

  it('closes the new runner panel on Escape, handing focus back', async () => {
    const wrapper = await open(fleet())
    await clickButton(wrapper, 'New runner')

    await wrapper.find('[role="dialog"]').trigger('keydown', { key: 'Escape' })
    await flushPromises()

    expect(wrapper.find('[role="dialog"]').exists()).toBe(false)
    expect(document.activeElement?.textContent?.trim()).toBe('New runner')
  })

  it('opens a runner’s logs from its row, and hands focus back when they close', async () => {
    const gateway = fleet()
    const builder = gateway.runners.find((runner) => runner.name === 'builder')!
    gateway.logs[builder.id] = [{ stream: 'stdout', text: 'Listening for Jobs' }]
    const wrapper = await open(gateway)

    await clickButton(wrapper, 'Logs', rowOf(wrapper, 'builder'))
    const dialog = wrapper.find('[role="dialog"]')
    expect(dialog.find('h2').text()).toBe('Logs of builder')
    expect(dialog.find('pre').text()).toBe('Listening for Jobs')

    await dialog.trigger('keydown', { key: 'Escape' })
    await flushPromises()

    expect(wrapper.find('[role="dialog"]').exists()).toBe(false)
    expect(document.activeElement?.textContent?.trim()).toBe('Logs')
    expect(rowOf(wrapper, 'builder').contains(document.activeElement)).toBe(true)
  })

  describe('kept current', () => {
    beforeEach(() => vi.useFakeTimers())
    afterEach(() => vi.useRealTimers())

    it('shows a runner that failed since it was loaded, without a reload', async () => {
      const gateway = fleet()
      const wrapper = await open(gateway)
      expect(wrapper.find('.counts').text()).toBe('3 running')

      Object.assign(gateway.runners[0]!, { status: 'restarting', exit_code: 1 })
      await vi.advanceTimersByTimeAsync(POLL_EVERY_MS)

      expect(rowOf(wrapper, 'builder').textContent).toContain('Restarting after exiting with 1')
      expect(rowOf(wrapper, 'builder').querySelector('.lamp')?.classList).toContain('lamp--trouble')
      expect(wrapper.find('.counts').text()).toBe('1 restarting, 2 running')
    })

    it('shows the server down, then the runners again once it is back', async () => {
      const gateway = fleet()
      const wrapper = await open(gateway)

      gateway.failWith = new GatewayError('The panel’s server cannot be reached.', null, null)
      await vi.advanceTimersByTimeAsync(POLL_EVERY_MS)
      expect(wrapper.find('[role="alert"]').text()).toContain('cannot be reached')
      expect(racks(wrapper)).toHaveLength(2)

      await vi.advanceTimersByTimeAsync(POLL_EVERY_MS)
      expect(wrapper.find('[role="alert"]').exists()).toBe(false)
    })
  })

  describe('with an image Docker does not have', () => {
    beforeEach(() => vi.useFakeTimers())
    afterEach(() => vi.useRealTimers())

    /** The panel over a gateway whose image Docker lacks, its form open and filled in for a runner named tester. */
    async function formFilled() {
      const gateway = fleet()
      const image = gateway.images[0]!
      image.present = false
      const wrapper = await open(gateway)
      await clickButton(wrapper, 'New runner')
      await wrapper.find('input[type="url"]').setValue('https://github.com/acme/site')
      await wrapper.find('input[type="password"]').setValue('AESOHC2S')
      await wrapper.findAll('[role="dialog"] input[type="text"]')[0]!.setValue('tester')
      const created = () => gateway.calls.filter((call) => call.startsWith('create'))
      return { gateway, image, wrapper, created }
    }

    it('pulls the image from the form, showing how far along, then creates the runner', async () => {
      const { gateway, image, wrapper, created } = await formFilled()
      expect(wrapper.find('[role="dialog"]').text()).toContain('which Docker does not have yet')

      await wrapper.find('[role="dialog"] form').trigger('submit')
      await flushPromises()
      expect(gateway.calls).toContain('pull github-official')
      expect(wrapper.find('[role="dialog"] progress').attributes('value')).toBeUndefined()
      expect(created()).toEqual([])

      image.pull = { status: 'pulling', progress: 55 }
      await vi.advanceTimersByTimeAsync(IMAGE_POLL_EVERY_MS)
      expect(wrapper.find('[role="dialog"] progress').attributes('value')).toBe('55')
      expect(wrapper.find('[role="dialog"]').text()).toContain('Pulling the image: 55%')
      expect(created()).toEqual([])

      Object.assign(image, { present: true, pull: null })
      await vi.advanceTimersByTimeAsync(IMAGE_POLL_EVERY_MS)
      expect(created()).toEqual(['create tester'])
      expect(wrapper.find('[role="dialog"]').exists()).toBe(false)
      expect(racks(wrapper)[0]).toEqual({ owner: 'acme', runners: ['tester', 'deployer'] })
    })

    it('goes on pulling with the form closed, and shows the pull when the form is opened again', async () => {
      const { image, wrapper, created } = await formFilled()
      await wrapper.find('[role="dialog"] form').trigger('submit')
      await flushPromises()

      await clickButton(wrapper, 'Cancel')
      expect(wrapper.find('[role="dialog"]').exists()).toBe(false)
      image.pull = { status: 'pulling', progress: 70 }
      await vi.advanceTimersByTimeAsync(IMAGE_POLL_EVERY_MS)

      await clickButton(wrapper, 'New runner')
      expect(wrapper.find('[role="dialog"] progress').attributes('value')).toBe('70')

      Object.assign(image, { present: true, pull: null })
      await vi.advanceTimersByTimeAsync(IMAGE_POLL_EVERY_MS)
      expect(wrapper.find('[role="dialog"] progress').exists()).toBe(false)
      expect(wrapper.find('[role="dialog"]').text()).toContain('which Docker has')
      // The form that asked for the runner was closed: none is created behind its back.
      expect(created()).toEqual([])
    })

    it('says why the pull failed, and creates nothing', async () => {
      const { image, wrapper, created } = await formFilled()
      await wrapper.find('[role="dialog"] form').trigger('submit')
      await flushPromises()

      image.pull = { status: 'failed', error: 'the image could not be pulled: error from registry: denied' }
      await vi.advanceTimersByTimeAsync(IMAGE_POLL_EVERY_MS)

      expect(wrapper.find('[role="dialog"] [role="alert"]').text()).toContain(
        'The image could not be pulled: error from registry: denied.',
      )
      expect(wrapper.find('[role="dialog"] button[type="submit"]').text()).toBe('Create runner')
      expect(created()).toEqual([])
    })
  })

  it('asks what Docker has of the images again each time the form is opened', async () => {
    const gateway = fleet()
    const wrapper = await open(gateway)
    const asked = () => gateway.calls.filter((call) => call === 'images').length
    expect(asked()).toBe(1)

    gateway.images[0]!.present = false
    await clickButton(wrapper, 'New runner')

    expect(asked()).toBe(2)
    expect(wrapper.find('[role="dialog"]').text()).toContain('which Docker does not have yet')
  })

  it('updates the image from the form, and says when it is up to date', async () => {
    vi.useFakeTimers()
    try {
      const gateway = fleet()
      const image = gateway.images[0]!
      const wrapper = await open(gateway)
      await clickButton(wrapper, 'New runner')

      await clickButton(wrapper, 'Update image')
      expect(gateway.calls).toContain('pull github-official')
      expect(wrapper.find('[role="dialog"] progress').exists()).toBe(true)

      image.pull = null
      await vi.advanceTimersByTimeAsync(IMAGE_POLL_EVERY_MS)

      expect(wrapper.find('[role="dialog"]').text()).toContain('The image is up to date.')
      expect(wrapper.find('[role="dialog"] progress').exists()).toBe(false)
    } finally {
      vi.useRealTimers()
    }
  })
})
