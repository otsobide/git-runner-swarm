import { flushPromises, mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'

import { GatewayError } from '../core/gateway'
import LoginForm from './LoginForm.vue'

function form(logIn: (password: string) => Promise<void>, ended = false) {
  return mount(LoginForm, { props: { logIn, ended }, attachTo: document.body })
}

/** The field the form's one label names, as a person finds it. */
function field(wrapper: ReturnType<typeof form>) {
  const label = wrapper.find('label')
  expect(label.text()).toBe('Password')
  return wrapper.find<HTMLInputElement>(`[id="${label.attributes('for')}"]`)
}

describe('LoginForm', () => {
  it('logs in with the password typed', async () => {
    const given: string[] = []
    const wrapper = form(async (password) => {
      given.push(password)
    })

    await field(wrapper).setValue('correct horse')
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(given).toEqual(['correct horse'])
    expect(wrapper.find('[role="alert"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('asks for the password in a field that hides it, focused as the form opens', () => {
    const wrapper = form(async () => {})

    expect(field(wrapper).attributes('type')).toBe('password')
    expect(field(wrapper).attributes('autocomplete')).toBe('current-password')
    expect(document.activeElement).toBe(field(wrapper).element)
    expect(wrapper.find('button[type="submit"]').text()).toBe('Log in')
    wrapper.unmount()
  })

  it('says in words that a wrong password is wrong, and hands the field back to type over', async () => {
    const wrapper = form(async () => {
      throw new GatewayError('that is not the panel\'s password', 401, null)
    })

    await field(wrapper).setValue('correct horsf')
    wrapper.find<HTMLButtonElement>('button[type="submit"]').element.focus()
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    const alert = wrapper.find('[role="alert"]')
    expect(alert.text()).toBe('That is not the panel\'s password.')
    expect(field(wrapper).attributes('aria-invalid')).toBe('true')
    expect(field(wrapper).attributes('aria-describedby')).toContain(alert.attributes('id'))
    expect(document.activeElement).toBe(field(wrapper).element)
    expect(field(wrapper).element.selectionStart).toBe(0)
    expect(field(wrapper).element.selectionEnd).toBe('correct horsf'.length)
    wrapper.unmount()
  })

  it('says why when it is not the password that is wrong', async () => {
    const wrapper = form(async () => {
      throw new GatewayError('too many wrong passwords; none is taken for the next 42 seconds', 429, null)
    })

    await field(wrapper).setValue('correct horse')
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(wrapper.find('[role="alert"]').text()).toBe(
      'Too many wrong passwords; none is taken for the next 42 seconds.',
    )
    wrapper.unmount()
  })

  it('forgets what was wrong once another password is sent', async () => {
    let wrong = true
    const wrapper = form(async () => {
      if (wrong) throw new GatewayError('that is not the panel\'s password', 401, null)
    })
    await field(wrapper).setValue('correct horsf')
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    wrong = false
    await field(wrapper).setValue('correct horse')
    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(wrapper.find('[role="alert"]').exists()).toBe(false)
    expect(field(wrapper).attributes('aria-invalid')).toBe('false')
    wrapper.unmount()
  })

  it('sends nothing when nothing was typed, and says to type the password', async () => {
    let asked = 0
    const wrapper = form(async () => {
      asked++
    })

    await wrapper.find('form').trigger('submit')
    await flushPromises()

    expect(asked).toBe(0)
    expect(wrapper.find('[role="alert"]').text()).toBe('Type the panel’s password.')
    expect(document.activeElement).toBe(field(wrapper).element)
    wrapper.unmount()
  })

  it('cannot be sent twice while it is logging in', async () => {
    let release: () => void = () => {}
    const wrapper = form(() => new Promise<void>((resolve) => (release = resolve)))
    await field(wrapper).setValue('correct horse')

    await wrapper.find('form').trigger('submit')

    const button = wrapper.find<HTMLButtonElement>('button[type="submit"]')
    expect(button.element.disabled).toBe(true)
    expect(button.text()).toBe('Logging in…')
    release()
    await flushPromises()
    expect(button.element.disabled).toBe(false)
    wrapper.unmount()
  })

  it('says a session ended only when one did', () => {
    const fresh = form(async () => {})
    const again = form(async () => {}, true)

    expect(fresh.find('[role="status"]').exists()).toBe(false)
    expect(again.find('[role="status"]').text()).toBe('Your session ended. Log in again to carry on.')
    fresh.unmount()
    again.unmount()
  })
})
