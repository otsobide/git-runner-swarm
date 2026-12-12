<script setup lang="ts">
import App from './App.vue'
import LoginForm from './components/LoginForm.vue'
import type { RunnersGateway } from './core/gateway'
import { noticingSessionEnd } from './core/session'
import { useSession } from './state/useSession'

/**
 * What stands before the panel: nothing, when it asks for no password;
 * the login form, when it asks for one and this browser is not logged in.
 */
const props = defineProps<{ gateway: RunnersGateway }>()

const { session, error, ended, logIn, logOut, end } = useSession(props.gateway)

/**
 * The gateway the panel itself works through. A session that ends while
 * the panel is open is found by the next request the API refuses, which
 * brings the login form back in the panel's place.
 */
const watched = noticingSessionEnd(props.gateway, end)
</script>

<template>
  <App v-if="session?.authenticated" :gateway="watched" :log-out="session.login ? logOut : undefined" />

  <div v-else class="page">
    <header class="masthead">
      <h1 class="brand">git-runner-swarm</h1>
    </header>

    <main>
      <LoginForm v-if="session" :log-in="logIn" :ended="ended" />
      <p v-else-if="error" class="alert" role="alert">
        {{ error.message }} The panel keeps trying every few seconds.
      </p>
      <p v-else class="quiet">Loading…</p>
    </main>
  </div>
</template>

<style scoped>
/* The panel's own frame and name, so the panel takes the form's place without a jump. */
.page {
  max-width: 80rem;
  margin: 0 auto;
  padding: var(--space-6) var(--space-4) var(--space-8);
}

.masthead {
  margin-bottom: var(--space-6);
}

.brand {
  font-size: var(--text-title);
  font-weight: 700;
  letter-spacing: -0.01em;
  line-height: 1.1;
}

.alert {
  padding: var(--space-3) var(--space-4);
  border: 1px solid var(--rule);
  border-left: 4px solid var(--lamp-down);
  border-radius: var(--radius-control);
  background: var(--rack);
}

.quiet {
  color: var(--ink-soft);
}

@media (min-width: 52rem) {
  .page {
    padding: var(--space-8);
  }
}
</style>
