<script setup lang="ts">
import { nextTick, onMounted, ref, useId } from 'vue'

const props = defineProps<{
  /** Logs in; fails as the gateway does when it cannot. */
  logIn: (password: string) => Promise<void>
  /** Whether this browser was logged in until its session ended, which is then said. */
  ended?: boolean
}>()

const password = ref('')
const error = ref<string | null>(null)
const pending = ref(false)
const field = ref<HTMLInputElement | null>(null)
const id = useId()

onMounted(() => field.value?.focus())

async function submit() {
  // Nothing typed is no guess at the password, and is not sent as one.
  if (password.value === '') return refuse('Type the panel’s password.')
  pending.value = true
  error.value = null
  try {
    await props.logIn(password.value)
  } catch (failure) {
    await refuse(sentence(failure instanceof Error ? failure.message : String(failure)))
  } finally {
    pending.value = false
  }
}

/** Says why nobody was logged in, and hands the field back with what was typed selected, to type over. */
async function refuse(why: string) {
  error.value = why
  await nextTick()
  field.value?.focus()
  field.value?.select()
}

/** A message as a sentence: capitalized, and ending with a full stop. */
function sentence(message: string): string {
  const text = message.charAt(0).toUpperCase() + message.slice(1)
  return /[.?!]$/.test(text) ? text : `${text}.`
}
</script>

<template>
  <section class="login" :aria-labelledby="`${id}-title`">
    <h2 :id="`${id}-title`" class="title">Log in</h2>
    <p v-if="ended" class="note" role="status">Your session ended. Log in again to carry on.</p>

    <form novalidate @submit.prevent="submit">
      <div class="field">
        <label :for="`${id}-password`">Password</label>
        <input
          :id="`${id}-password`"
          ref="field"
          v-model="password"
          type="password"
          required
          autocomplete="current-password"
          spellcheck="false"
          :aria-invalid="error !== null"
          :aria-describedby="error === null ? `${id}-hint` : `${id}-error ${id}-hint`"
        />
        <p v-if="error" :id="`${id}-error`" class="error" role="alert">{{ error }}</p>
        <p :id="`${id}-hint`" class="hint">The one this panel was given as <code>GRS_PASSWORD</code>.</p>
      </div>

      <button class="button button--primary" type="submit" :disabled="pending">
        {{ pending ? 'Logging in…' : 'Log in' }}
      </button>
    </form>
  </section>
</template>

<style scoped>
.login {
  display: grid;
  gap: var(--space-4);
  max-width: 26rem;
  padding: var(--space-6);
  border: 1px solid var(--rule);
  border-radius: var(--radius-rack);
  background: var(--rack);
}

.title {
  font-size: var(--text-owner);
  font-weight: 700;
}

.field {
  display: grid;
  gap: var(--space-1);
  margin-bottom: var(--space-6);
}

label {
  font-weight: 600;
}

input {
  min-height: 2.5rem;
  padding: 0 var(--space-3);
  border: 1px solid var(--rule);
  border-radius: var(--radius-control);
  background: var(--field);
}

input[aria-invalid='true'] {
  border-color: var(--danger-ink);
}

.hint,
.note {
  color: var(--ink-soft);
  font-size: var(--text-small);
}

.error {
  color: var(--danger-ink);
  font-size: var(--text-small);
  font-weight: 600;
}
</style>
