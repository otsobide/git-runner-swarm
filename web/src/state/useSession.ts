import { onScopeDispose, ref } from 'vue'

import { asGatewayError, type GatewayError, type RunnersGateway } from '../core/gateway'
import type { Session } from '../core/session'
import { POLL_EVERY_MS } from './useRunners'

/**
 * Whether the panel asks for a password, and whether this browser is
 * logged in: what decides between the login form and the panel. It is
 * asked of the server once, and again every `retryEvery` milliseconds for
 * as long as the server does not answer, until the scope it was created
 * in ends.
 */
export function useSession(gateway: RunnersGateway, retryEvery = POLL_EVERY_MS) {
  /** What the server says of the session, once it has said. */
  const session = ref<Session | null>(null)
  /** Why the session could not be asked for, the last time it was. */
  const error = ref<GatewayError | null>(null)
  /** Whether this browser was logged in until its session ended, and not by logging out. */
  const ended = ref(false)

  let over = false
  let next: ReturnType<typeof setTimeout> | undefined

  async function ask(): Promise<void> {
    try {
      session.value = await gateway.session()
      error.value = null
    } catch (failure) {
      error.value = asGatewayError(failure)
      if (!over) next = setTimeout(() => void ask(), retryEvery)
    }
  }

  /** Logs in. Fails as the gateway does, for the form to show why. */
  async function logIn(password: string): Promise<void> {
    await gateway.logIn(password)
    session.value = { login: true, authenticated: true }
    ended.value = false
  }

  /** Logs out. Fails as the gateway does, and this browser is then still logged in. */
  async function logOut(): Promise<void> {
    await gateway.logOut()
    session.value = { login: true, authenticated: false }
    ended.value = false
  }

  /**
   * Takes the session for ended, as the API says it is when it refuses a
   * request for want of one: the server was restarted, or the session
   * was left unused until it ended.
   */
  function end(): void {
    // A request still on its way when this browser logged out is refused
    // too, and that is no session ending.
    if (session.value?.authenticated !== true) return
    session.value = { login: true, authenticated: false }
    ended.value = true
  }

  void ask()
  onScopeDispose(() => {
    over = true
    clearTimeout(next)
  })

  return { session, error, ended, logIn, logOut, end }
}
