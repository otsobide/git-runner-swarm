import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { logClock } from '../core/runner'
import { aRunner, FakeGateway } from '../testing/fakeGateway'
import RunnerLogs from './RunnerLogs.vue'

const runner = aRunner({ name: 'builder' })

async function logsOf(gateway: FakeGateway) {
  const wrapper = mount(RunnerLogs, { props: { runner, gateway }, attachTo: document.body })
  await flushPromises()
  await vi.advanceTimersByTimeAsync(200)
  return wrapper
}

describe('RunnerLogs', () => {
  beforeEach(() => vi.useFakeTimers())
  afterEach(() => vi.useRealTimers())

  it('shows the runner’s latest lines, oldest first, each as it was written', async () => {
    const gateway = new FakeGateway([runner])
    gateway.logs[runner.id] = [
      { stream: 'stdout', text: 'Listening for Jobs', time: null },
      { stream: 'stderr', text: 'Http response code: NotFound', time: null },
    ]

    const wrapper = await logsOf(gateway)

    expect(wrapper.find('h2').text()).toBe('Logs of builder')
    const lines = wrapper.findAll('.line')
    expect(lines.map((line) => line.text())).toEqual(['Listening for Jobs', 'Http response code: NotFound'])
    expect(lines[1]!.classes()).toContain('line--stderr')
    wrapper.unmount()
  })

  it('shows each line as the runner writes it, saying the log is live', async () => {
    const gateway = new FakeGateway([runner])
    const wrapper = await logsOf(gateway)

    gateway.log(runner.id, { stream: 'stdout', text: 'Running job: build', time: null })
    await vi.advanceTimersByTimeAsync(200)

    expect(wrapper.find('pre').text()).toBe('Running job: build')
    expect(wrapper.find('[role="status"]').text()).toBe('Live: lines appear as the runner writes them.')
    wrapper.unmount()
  })

  it('shows when each line was written, on a clock, unless times are hidden', async () => {
    const gateway = new FakeGateway([runner])
    gateway.logs[runner.id] = [{ stream: 'stdout', text: 'Listening for Jobs', time: '2026-11-10T07:07:20.123Z' }]
    const wrapper = await logsOf(gateway)

    const time = wrapper.find('.line time')
    expect(time.text()).toBe(logClock('2026-11-10T07:07:20.123Z'))
    expect(time.attributes('datetime')).toBe('2026-11-10T07:07:20.123Z')
    expect(time.attributes('title')).toContain('123')
    expect(wrapper.find('.line').text()).toBe(`${logClock('2026-11-10T07:07:20.123Z')} Listening for Jobs`)

    await wrapper.find('input[type="checkbox"]').setValue(false)

    expect(wrapper.find('.line time').exists()).toBe(false)
    expect(wrapper.find('.line').text()).toBe('Listening for Jobs')
    wrapper.unmount()
  })

  it('offers the whole log to download', async () => {
    const wrapper = await logsOf(new FakeGateway([runner]))

    const download = wrapper.find('a[download]')
    expect(download.text()).toBe('Download')
    expect(download.attributes('href')).toBe(`/fake/runners/${runner.id}/logs/download`)
    wrapper.unmount()
  })

  it('says when the connection dropped, and when the runner stopped', async () => {
    const gateway = new FakeGateway([runner])
    const wrapper = await logsOf(gateway)
    const status = () => wrapper.find('[role="status"]').text()

    gateway.dropLog(runner.id)
    await flushPromises()
    expect(status()).toBe('The connection dropped. Reconnecting…')

    gateway.endLog(runner.id)
    await flushPromises()
    expect(status()).toBe('The runner has stopped. Its lines appear here again once it runs.')
    wrapper.unmount()
  })

  it('says when the log is read every few seconds, as it cannot be followed', async () => {
    const gateway = new FakeGateway([runner])
    gateway.followsLogs = false
    gateway.logs[runner.id] = [{ stream: 'stdout', text: 'Listening for Jobs', time: null }]

    const wrapper = await logsOf(gateway)
    expect(wrapper.text()).toContain('Reading the log…')
    await vi.advanceTimersByTimeAsync(5_000)

    expect(wrapper.find('[role="status"]').text()).toBe(
      'Read again every few seconds, as this connection does not pass a live log on.',
    )
    expect(wrapper.find('pre').text()).toBe('Listening for Jobs')
    wrapper.unmount()
  })

  it('says when the runner has logged nothing yet', async () => {
    const wrapper = await logsOf(new FakeGateway([runner]))

    expect(wrapper.text()).toContain('It has logged nothing yet.')
    expect(wrapper.find('pre').exists()).toBe(false)
    wrapper.unmount()
  })

  it('says why the log cannot be read', async () => {
    const wrapper = await logsOf(new FakeGateway([]))

    expect(wrapper.find('[role="alert"]').text()).toBe(
      `there is no runner ${runner.id} The panel keeps trying every few seconds.`,
    )
    wrapper.unmount()
  })

  it('starts at its Close button, and closes on it or on Escape', async () => {
    const wrapper = await logsOf(new FakeGateway([runner]))

    expect(document.activeElement?.textContent).toBe('Close')
    await wrapper.find('button').trigger('click')
    await wrapper.find('[role="dialog"]').trigger('keydown', { key: 'Escape' })

    expect(wrapper.emitted('close')).toHaveLength(2)
    wrapper.unmount()
  })
})
