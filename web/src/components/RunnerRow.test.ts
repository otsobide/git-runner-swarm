import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'

import type { Runner } from '../core/runner'
import { aRunner } from '../testing/fakeGateway'
import RunnerRow from './RunnerRow.vue'

function row(runner: Runner, busy = false) {
  return mount(RunnerRow, { props: { runner, busy } })
}

function button(wrapper: ReturnType<typeof row>, text: string) {
  const found = wrapper.findAll('button').find((button) => button.text() === text)
  if (found === undefined) throw new Error(`no ${text} button`)
  return found
}

function buttons(wrapper: ReturnType<typeof row>) {
  return wrapper.findAll('button').map((button) => button.text())
}

describe('RunnerRow', () => {
  it('shows what a runner is and how it is doing', () => {
    const wrapper = row(aRunner({ name: 'builder', labels: ['gpu', 'large'], status: 'exited', exit_code: 1 }))

    expect(wrapper.find('h3').text()).toBe('builder')
    expect(wrapper.text()).toContain('Failed, exited with 1')
    expect(wrapper.text()).toContain('mindweaver')
    expect(wrapper.findAll('.label').map((label) => label.text())).toEqual(['gpu', 'large'])
    expect(wrapper.find('.lamp').classes()).toContain('lamp--down')
  })

  it('says a runner could not register, and where to find why', () => {
    const unregistered = row(aRunner({ status: 'exited', exit_code: 78, registration_failed: true }))

    expect(unregistered.find('.status').text()).toBe('Could not register')
    expect(unregistered.find('.why').text()).toBe('Its logs say why')
    expect(unregistered.find('.lamp').classes()).toContain('lamp--down')
    expect(buttons(unregistered)).toEqual(['Start', 'Logs', 'Delete'])
    expect(row(aRunner({ status: 'exited', exit_code: 1 })).find('.why').exists()).toBe(false)
  })

  it('says which job a running runner is running, its lamp as any running runner’s', () => {
    const working = row(aRunner({ busy: true, job: 'test (ubuntu-24.04, 22)' }))
    const waiting = row(aRunner())

    expect(working.find('.status').text()).toBe('Running job test (ubuntu-24.04, 22)')
    expect(working.find('.lamp').classes()).toContain('lamp--up')
    expect(waiting.find('.status').text()).toBe('Running')
    expect(waiting.find('.lamp').classes()).toContain('lamp--up')
  })

  it('says a runner serving an owner serves every repository', () => {
    const wrapper = row(aRunner({ repository: null, scope: 'owner', lifecycle: 'ephemeral' }))

    expect(wrapper.find('.serves').text()).toBe('Every repository, one job at a time')
  })

  it('says what a runner may use of its host, when it is limited', () => {
    const limited = row(aRunner({ cpus: '2', memory: '4g' }))
    const unlimited = row(aRunner())

    expect(limited.find('.limits').text()).toBe('Up to 2 CPUs and 4 GiB of memory')
    expect(unlimited.find('.limits').exists()).toBe(false)
  })

  it('says which Docker a runner’s jobs use, when they have one', () => {
    expect(row(aRunner({ docker: 'host' })).find('.engine').text()).toBe('Its jobs use this host’s Docker')
    expect(row(aRunner({ docker: 'own' })).find('.engine').text()).toBe('Its jobs use a Docker of its own')
    expect(row(aRunner()).find('.engine').exists()).toBe(false)
  })

  it('says when a runner’s jobs use this host’s GPUs', () => {
    expect(row(aRunner({ host_gpu: true })).find('.gpu').text()).toBe('Its jobs use this host’s GPUs')
    expect(row(aRunner()).find('.gpu').exists()).toBe(false)
  })

  it('opens the runner’s logs, whatever it is doing', async () => {
    const runner = aRunner({ status: 'exited', exit_code: 1 })
    const wrapper = row(runner, true)

    await button(wrapper, 'Logs').trigger('click')

    expect(wrapper.emitted('logs')).toEqual([[runner]])
  })

  it('offers to stop a running runner', async () => {
    const runner = aRunner({ status: 'running' })
    const wrapper = row(runner)

    expect(buttons(wrapper)).toEqual(['Stop', 'Logs', 'Delete'])
    await button(wrapper, 'Stop').trigger('click')
    expect(wrapper.emitted('stop')).toEqual([[runner]])
  })

  it('asks before it stops a runner that is running a job, saying what becomes of the job', async () => {
    const runner = aRunner({ name: 'builder', busy: true, job: 'build' })
    const wrapper = row(runner)

    await button(wrapper, 'Stop').trigger('click')
    expect(wrapper.emitted('stop')).toBeUndefined()
    expect(wrapper.find('.confirm').text()).toBe('Stop builder? It is running job build, which will be cancelled.')
    expect(buttons(wrapper)).toEqual(['Stop', 'Keep running'])

    await button(wrapper, 'Stop').trigger('click')
    expect(wrapper.emitted('stop')).toEqual([[runner]])
    expect(wrapper.find('.confirm').exists()).toBe(false)
  })

  it('asks before it stops a runner that is running a job it has no name for', async () => {
    const runner = aRunner({ name: 'builder', busy: true })
    const wrapper = row(runner)
    expect(wrapper.find('.status').text()).toBe('Running a job')

    await button(wrapper, 'Stop').trigger('click')
    expect(wrapper.emitted('stop')).toBeUndefined()
    expect(wrapper.find('.confirm').text()).toBe('Stop builder? It is running a job, which will be cancelled.')

    await button(wrapper, 'Stop').trigger('click')
    expect(wrapper.emitted('stop')).toEqual([[runner]])
  })

  it('keeps a runner running its job when told to', async () => {
    const wrapper = row(aRunner({ busy: true, job: 'build' }))

    await button(wrapper, 'Stop').trigger('click')
    await button(wrapper, 'Keep running').trigger('click')

    expect(buttons(wrapper)).toEqual(['Stop', 'Logs', 'Delete'])
    expect(wrapper.emitted('stop')).toBeUndefined()
  })

  it('still asks, of the runner alone, when the job ends while it is asking', async () => {
    const runner = aRunner({ name: 'builder', busy: true, job: 'build' })
    const wrapper = row(runner)
    await button(wrapper, 'Stop').trigger('click')

    await wrapper.setProps({ runner: { ...runner, busy: false, job: null } })

    expect(wrapper.find('.confirm').text()).toBe('Stop builder?')
    expect(wrapper.emitted('stop')).toBeUndefined()
  })

  it('gives a question that warns of a job a line of its own, and a plain one none', async () => {
    const working = row(aRunner({ busy: true, job: 'build' }))
    const waiting = row(aRunner())
    expect(working.find('.actions').classes()).not.toContain('actions--warning')

    await button(working, 'Stop').trigger('click')
    await button(waiting, 'Delete').trigger('click')

    expect(working.find('.actions').classes()).toContain('actions--warning')
    expect(waiting.find('.actions').classes()).not.toContain('actions--warning')
  })

  it('offers to start a stopped runner', async () => {
    const runner = aRunner({ status: 'exited', exit_code: 0 })
    const wrapper = row(runner)

    expect(buttons(wrapper)).toEqual(['Start', 'Logs', 'Delete'])
    await button(wrapper, 'Start').trigger('click')
    expect(wrapper.emitted('start')).toEqual([[runner]])
  })

  it('deletes a runner only once asked again', async () => {
    const runner = aRunner({ name: 'builder' })
    const wrapper = row(runner)

    await button(wrapper, 'Delete').trigger('click')
    expect(wrapper.emitted('remove')).toBeUndefined()
    expect(wrapper.text()).toContain('Delete builder?')

    await button(wrapper, 'Delete').trigger('click')
    expect(wrapper.emitted('remove')).toEqual([[runner]])
  })

  it('says what deleting a runner does to the job it is running', async () => {
    const runner = aRunner({ name: 'builder', busy: true, job: 'deploy: production' })
    const wrapper = row(runner)

    await button(wrapper, 'Delete').trigger('click')
    expect(wrapper.find('.confirm').text()).toBe(
      'Delete builder? It is running job deploy: production, which will be cancelled.',
    )

    await button(wrapper, 'Delete').trigger('click')
    expect(wrapper.emitted('remove')).toEqual([[runner]])
  })

  it('keeps a runner it was asked to delete when told to', async () => {
    const wrapper = row(aRunner())

    await button(wrapper, 'Delete').trigger('click')
    await button(wrapper, 'Keep').trigger('click')

    expect(buttons(wrapper)).toEqual(['Stop', 'Logs', 'Delete'])
    expect(wrapper.emitted('remove')).toBeUndefined()
  })

  it('offers nothing but its logs while something is being done to the runner', () => {
    const wrapper = row(aRunner(), true)

    const enabled = wrapper.findAll('button').filter((button) => button.attributes('disabled') === undefined)
    expect(enabled.map((button) => button.text())).toEqual(['Logs'])
  })


  it('says what GitHub says of the runner, when the panel knows', () => {
    const said = (github: Runner['github']) => row(aRunner({ github })).find('.github')

    expect(said({ status: 'online', busy: false }).text()).toBe('Idle on GitHub')
    expect(said({ status: 'online', busy: true }).text()).toBe('Busy on GitHub')
    expect(said({ status: 'offline', busy: false }).text()).toBe('Offline on GitHub')
    expect(said({ status: 'unregistered', busy: false }).text()).toBe('Not registered on GitHub')
    expect(said(null).exists()).toBe(false)
  })

  it('says when a runner is replaced after each job', () => {
    const replaced = row(aRunner({ lifecycle: 'ephemeral', replace: true }))

    expect(replaced.find('.replace').text()).toBe('Replaced by a new runner after each job')
    expect(row(aRunner({ lifecycle: 'ephemeral' })).find('.replace').exists()).toBe(false)
  })
})
