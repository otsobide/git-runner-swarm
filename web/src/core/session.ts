import { GatewayError, type RunnersGateway } from './gateway'

/**
 * Who may use the panel, as `GET /api/session` answers it. A panel given
 * no password asks for none, and anyone who reaches it may use it.
 */
export interface Session {
  /** Whether the panel asks for a password at all. */
  login: boolean
  /** Whether this browser may use the panel: it is logged in, or there is nothing to log in to. */
  authenticated: boolean
}

/**
 * `gateway`, with `ended` told whenever the API refuses a call for want
 * of a session: the server was restarted, or the session was left unused
 * until it ended. Every call is answered, or fails, exactly as it would
 * have: the one who made it still hears of the failure.
 *
 * Whatever the gateway comes to do is watched without being listed here.
 */
export function noticingSessionEnd<Gateway extends RunnersGateway>(gateway: Gateway, ended: () => void): Gateway {
  return new Proxy(gateway, {
    get(target, property) {
      const member: unknown = Reflect.get(target, property, target)
      if (typeof member !== 'function') return member
      return (...given: unknown[]): unknown => {
        const answer: unknown = Reflect.apply(member, target, given)
        if (answer instanceof Promise) {
          answer.catch((error: unknown) => {
            if (error instanceof GatewayError && error.status === 401) ended()
          })
        }
        return answer
      }
    },
  })
}
