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
