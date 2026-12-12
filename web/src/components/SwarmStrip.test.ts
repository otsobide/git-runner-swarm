import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'

import { aRunner } from '../testing/fakeGateway'
import SwarmStrip from './SwarmStrip.vue'

describe('SwarmStrip', () => {
  it('lights a lamp for every runner, the failing ones first', () => {
    const wrapper = mount(SwarmStrip, {
      props: {
        runners: [
          aRunner({ name: 'fine' }),
          aRunner({ name: 'stopped', status: 'exited', exit_code: 0 }),
          aRunner({ name: 'broken', status: 'exited', exit_code: 1 }),
          aRunner({ name: 'looping', status: 'restarting', exit_code: 1 }),
        ],
      },
    })

    expect(wrapper.findAll('li').map((lamp) => lamp.attributes('title')?.split(':')[0])).toEqual([
      'broken',
      'looping',
      'fine',
      'stopped',
    ])
  })

  it('says on each lamp which job its runner is running', () => {
    const wrapper = mount(SwarmStrip, {
      props: { runners: [aRunner({ name: 'builder', busy: true, job: 'build' }), aRunner({ name: 'tester' })] },
    })

    expect(wrapper.findAll('li').map((lamp) => lamp.attributes('title'))).toEqual([
      'builder: Running job build',
      'tester: Running',
    ])
  })

  it('counts the runners by how they are doing, in words', () => {
    const wrapper = mount(SwarmStrip, {
      props: { runners: [aRunner(), aRunner(), aRunner({ status: 'exited', exit_code: 1 })] },
    })

    expect(wrapper.find('.counts').text()).toBe('1 failed, 2 running')
  })

  it('says how many of the running runners are on a job, when any is', () => {
    const wrapper = mount(SwarmStrip, {
      props: {
        runners: [
          aRunner({ busy: true, job: 'build' }),
          aRunner({ busy: true, job: 'test (ubuntu-24.04, 22)' }),
          aRunner(),
          aRunner({ status: 'exited', exit_code: 0 }),
        ],
      },
    })

    expect(wrapper.find('.counts').text()).toBe('3 running (2 on a job), 1 stopped')
  })

  it('says there are no runners when there are none', () => {
    const wrapper = mount(SwarmStrip, { props: { runners: [] } })

    expect(wrapper.find('.counts').text()).toBe('No runners')
    expect(wrapper.findAll('li')).toHaveLength(0)
  })
})
