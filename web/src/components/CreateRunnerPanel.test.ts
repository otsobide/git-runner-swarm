import { flushPromises, mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'

import { GatewayError } from '../core/gateway'
import type { NewRunner, Runner, RunnerImage } from '../core/runner'
import { aRunner, officialImage } from '../testing/fakeGateway'
import CreateRunnerPanel from './CreateRunnerPanel.vue'

function panel(
  create: (runner: NewRunner) => Promise<Runner>,
  images: RunnerImage[] = [officialImage],
  account = false,
) {
  return mount(CreateRunnerPanel, { props: { images, create, account }, attachTo: document.body })
}

async function fill(wrapper: ReturnType<typeof panel>) {
  await wrapper.find('input[type="url"]').setValue('https://github.com/otsobide/mindweaver')
  await wrapper.find('input[type="password"]').setValue('AESOHC2S')
  const [name, labels] = wrapper.findAll('input[type="text"]')
  await name!.setValue('builder')
  await labels!.setValue('gpu, large  docker')
}

/** The checkbox a choice's title names, as a person finds it. */
function choice(wrapper: ReturnType<typeof panel>, title: string) {
  const label = wrapper.findAll('label.choice').find((label) => label.find('strong').text() === title)
  if (label === undefined) throw new Error(`no ${title} choice`)
  return label.find('input[type="checkbox"]')
}

/** The input a label names, as a person finds it. */
function labelled(wrapper: ReturnType<typeof panel>, text: string) {
  const label = wrapper.findAll('label').find((label) => label.text() === text)
  if (label === undefined) throw new Error(`no ${text} label`)
  return wrapper.find(`[id="${label.attributes('for')}"]`)
}

describe('CreateRunnerPanel', () => {
  it('creates the runner the form describes', async () => {
    const asked: NewRunner[] = []
    const created = aRunner({ name: 'builder' })
    const wrapper = panel(async (runner) => {
      asked.push(runner)
      return created
    })

    await fill(wrapper)
    await wrapper.find('input[value="ephemeral"]').setValue(true)
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(asked).toEqual([
      {
        url: 'https://github.com/otsobide/mindweaver',
        token: 'AESOHC2S',
        name: 'builder',
        labels: ['gpu', 'large', 'docker'],
        lifecycle: 'ephemeral',
        image: 'github-official',
      },
    ])
    expect(wrapper.emitted('created')).toEqual([[created]])
    wrapper.unmount()
  })

  it('creates a runner limited as the form says', async () => {
    const asked: NewRunner[] = []
    const wrapper = panel(async (runner) => {
      asked.push(runner)
      return aRunner()
    })

    await fill(wrapper)
    await labelled(wrapper, 'CPUs').setValue(' 1.5 ')
    await labelled(wrapper, 'Memory').setValue('4g')
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(asked[0]).toMatchObject({ cpus: '1.5', memory: '4g' })
    wrapper.unmount()
  })

  it('asks for no limits when they are left empty', async () => {
    const asked: NewRunner[] = []
    const wrapper = panel(async (runner) => {
      asked.push(runner)
      return aRunner()
    })

    await fill(wrapper)
    await labelled(wrapper, 'Memory').setValue('  ')
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(asked[0]).not.toHaveProperty('cpus')
    expect(asked[0]).not.toHaveProperty('memory')
    wrapper.unmount()
  })

  it('gives the runner’s jobs no Docker unless asked, and then the one chosen', async () => {
    const asked: NewRunner[] = []
    const wrapper = panel(async (runner) => {
      asked.push(runner)
      return aRunner()
    })

    await fill(wrapper)
    await wrapper.find('form').trigger('submit')
    await flushPromises()
    await wrapper.find('input[name="docker"][value="own"]').setValue(true)
    await wrapper.find('form').trigger('submit')
    await flushPromises()
    await wrapper.find('input[name="docker"][value="host"]').setValue(true)
    await wrapper.find('form').trigger('submit')
    await flushPromises()
    await wrapper.find('input[name="docker"][value="none"]').setValue(true)
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(asked[0]).not.toHaveProperty('docker')
    expect(asked[1]).toMatchObject({ docker: 'own' })
    expect(asked[2]).toMatchObject({ docker: 'host' })
    expect(asked[3]).not.toHaveProperty('docker')
    expect(asked[1]).not.toHaveProperty('host_gpu')
    wrapper.unmount()
  })

  it('says of each Docker what it means for the runner’s jobs, and what it costs', () => {
    const wrapper = panel(async () => aRunner())

    const choices = wrapper
      .findAll('label.choice')
      .filter((label) => label.find('input[name="docker"]').exists())
      .map((label) => [label.find('strong').text(), label.find('.hint').text()])

    expect(choices.map(([title]) => title)).toEqual(['No Docker', 'A Docker of its own', 'This host’s Docker'])
    expect((wrapper.find('input[name="docker"][value="none"]').element as HTMLInputElement).checked).toBe(true)
    expect(choices[1]![1]).toContain('runs privileged')
    expect(choices[2]![1]).toContain('control this host as root does')
    wrapper.unmount()
  })

  it('gives the runner’s jobs this host’s GPUs only when asked', async () => {
    const asked: NewRunner[] = []
    const wrapper = panel(async (runner) => {
      asked.push(runner)
      return aRunner()
    })

    await fill(wrapper)
    await wrapper.find('form').trigger('submit')
    await flushPromises()
    await choice(wrapper, 'Give its jobs this host’s GPUs').setValue(true)
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(asked[0]).not.toHaveProperty('host_gpu')
    expect(asked[1]).toMatchObject({ host_gpu: true })
    expect(asked[1]).not.toHaveProperty('docker')
    wrapper.unmount()
  })

  it('points at a limit the API refused', async () => {
    const wrapper = panel(() =>
      Promise.reject(new GatewayError('invalid memory limit: it is less than the 6 MiB allowed', 422, 'memory limit')),
    )

    await fill(wrapper)
    await labelled(wrapper, 'Memory').setValue('5m')
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(labelled(wrapper, 'Memory').attributes('aria-invalid')).toBe('true')
    expect(labelled(wrapper, 'CPUs').attributes('aria-invalid')).toBe('false')
    expect(wrapper.find('.error').text()).toBe('It is less than the 6 MiB allowed.')
    wrapper.unmount()
  })

  it('shows why the API refused a value under the field holding it', async () => {
    const wrapper = panel(() =>
      Promise.reject(new GatewayError('a runner named builder already serves https://github.com/otsobide/mindweaver', 409, 'runner name')),
    )

    await fill(wrapper)
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    const name = wrapper.findAll('input[type="text"]')[0]!
    expect(name.attributes('aria-invalid')).toBe('true')
    expect(name.element.parentElement!.textContent).toContain(
      'A runner named builder already serves https://github.com/otsobide/mindweaver.',
    )
    expect(wrapper.emitted('created')).toBeUndefined()
    wrapper.unmount()
  })

  it('shows a refusal of the domain’s without repeating which value it was', async () => {
    const wrapper = panel(() =>
      Promise.reject(new GatewayError('invalid URL: it names no owner or repository', 422, 'URL')),
    )

    await fill(wrapper)
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(wrapper.find('.error').text()).toBe('It names no owner or repository.')
    wrapper.unmount()
  })

  it('shows a failure no field is to blame for above the form', async () => {
    const wrapper = panel(() =>
      Promise.reject(new GatewayError('the image ghcr.io/actions/actions-runner:latest could not be pulled', 502, null)),
    )

    await fill(wrapper)
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(wrapper.find('.form-error').text()).toBe(
      'The image ghcr.io/actions/actions-runner:latest could not be pulled.',
    )
    wrapper.unmount()
  })

  it('waits for the runner before it can be asked for again', async () => {
    let finish: (runner: Runner) => void = () => {}
    const wrapper = panel(() => new Promise((resolve) => (finish = resolve)))

    await fill(wrapper)
    await wrapper.find('form').trigger('submit')
    const submit = wrapper.find('button[type="submit"]')
    expect(submit.text()).toBe('Creating runner…')
    expect(submit.attributes('disabled')).toBeDefined()

    finish(aRunner())
    await flushPromises()
    expect(submit.text()).toBe('Create runner')
    wrapper.unmount()
  })

  it('offers a choice of image only when there is one to make', async () => {
    const custom: RunnerImage = { ...officialImage, key: 'github-custom', image: 'mine/runner:1', description: 'Mine' }

    expect(panel(async () => aRunner()).find('select').exists()).toBe(false)

    const wrapper = panel(async () => aRunner(), [officialImage, custom])
    await wrapper.find('select').setValue('github-custom')
    expect(wrapper.text()).toContain('Runs mine/runner:1')
    wrapper.unmount()
  })

  it('starts at the first field, and closes on Cancel or Escape', async () => {
    const wrapper = panel(async () => aRunner())

    expect(document.activeElement).toBe(wrapper.find('input[type="url"]').element)
    await wrapper.findAll('button').find((button) => button.text() === 'Cancel')!.trigger('click')
    await wrapper.find('[role="dialog"]').trigger('keydown', { key: 'Escape' })

    expect(wrapper.emitted('close')).toHaveLength(2)
    wrapper.unmount()
  })


  it('asks for a token unless the panel has an account on GitHub, and then says it may be left empty', () => {
    const without = panel(async () => aRunner())
    const withAccount = panel(async () => aRunner(), [officialImage], true)
    const token = (wrapper: ReturnType<typeof panel>) => wrapper.find('input[type="password"]')
    const hint = (wrapper: ReturnType<typeof panel>) =>
      wrapper.find(`[id="${token(wrapper).attributes('aria-describedby')}"]`).text()

    expect(token(without).attributes('required')).toBeDefined()
    expect(hint(without)).not.toContain('Leave empty')
    expect(token(withAccount).attributes('required')).toBeUndefined()
    expect(hint(withAccount)).toContain('Leave empty to have the panel ask GitHub for one.')
    without.unmount()
    withAccount.unmount()
  })

  it('creates a runner without a token, for the panel to ask GitHub for one', async () => {
    const asked: NewRunner[] = []
    const wrapper = panel(
      async (runner) => {
        asked.push(runner)
        return aRunner()
      },
      [officialImage],
      true,
    )

    await fill(wrapper)
    await wrapper.find('input[type="password"]').setValue('')
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(asked[0]?.token).toBe('')
    expect(wrapper.emitted('created')).toHaveLength(1)
    wrapper.unmount()
  })

  it('offers to replace a runner after its job only when it takes one job and the panel has an account', async () => {
    const replacing = (wrapper: ReturnType<typeof panel>) =>
      wrapper.findAll('label.choice').some((label) => label.find('strong').text() === 'Replace it with a new runner')
    const without = panel(async () => aRunner())
    const withAccount = panel(async () => aRunner(), [officialImage], true)

    await without.find('input[value="ephemeral"]').setValue(true)
    expect(replacing(without)).toBe(false)

    expect(replacing(withAccount)).toBe(false)
    await withAccount.find('input[value="ephemeral"]').setValue(true)
    expect(replacing(withAccount)).toBe(true)
    without.unmount()
    withAccount.unmount()
  })

  it('asks for a runner replaced after each job only when it is chosen for a runner taking one', async () => {
    const asked: NewRunner[] = []
    const wrapper = panel(
      async (runner) => {
        asked.push(runner)
        return aRunner()
      },
      [officialImage],
      true,
    )
    await fill(wrapper)

    await wrapper.find('input[value="ephemeral"]').setValue(true)
    await wrapper.find('form').trigger('submit')
    await flushPromises()
    await choice(wrapper, 'Replace it with a new runner').setValue(true)
    await wrapper.find('form').trigger('submit')
    await flushPromises()
    // Chosen, then the runner made one that takes job after job: not asked for.
    await wrapper.find('input[value="persistent"]').setValue(true)
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(asked.map((runner) => runner.replace)).toEqual([undefined, true, undefined])
    wrapper.unmount()
  })

  it('shows why a runner cannot be replaced under the choice to replace it', async () => {
    const wrapper = panel(
      async () => {
        throw new GatewayError('the panel has no account on github to replace runners with', 422, 'replacement')
      },
      [officialImage],
      true,
    )
    await fill(wrapper)
    await wrapper.find('input[value="ephemeral"]').setValue(true)
    await choice(wrapper, 'Replace it with a new runner').setValue(true)

    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(wrapper.find('[role="alert"]').text()).toBe('The panel has no account on github to replace runners with.')
    expect(wrapper.find('.form-error').exists()).toBe(false)
    wrapper.unmount()
  })
})
