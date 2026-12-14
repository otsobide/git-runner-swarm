<script setup lang="ts">
import { computed, ref } from 'vue'

import {
  canStart,
  canStop,
  createdAgo,
  githubText,
  healthOf,
  isBusy,
  jobWarning,
  limitsText,
  type Runner,
  statusText,
} from '../core/runner'
import StatusLamp from './StatusLamp.vue'

const props = defineProps<{ runner: Runner; busy: boolean }>()
const emit = defineEmits<{ start: [Runner]; stop: [Runner]; remove: [Runner]; logs: [Runner] }>()

const health = computed(() => healthOf(props.runner))
const limits = computed(() => limitsText(props.runner))
const github = computed(() => githubText(props.runner))
/** Deleting asks once more, in the row itself, before it is done. */
const confirming = ref(false)

function remove() {
  confirming.value = false
  emit('remove', props.runner)
}

/**
 * Stopping asks once more too, but only of a runner that is running a
 * job, which stopping cancels. An idle runner is stopped at once: it
 * loses nothing, and can be started again.
 */
const stopping = ref(false)

function askToStop() {
  if (isBusy(props.runner)) stopping.value = true
  else emit('stop', props.runner)
}

function stop() {
  stopping.value = false
  emit('stop', props.runner)
}

/** The question asked before `action`, saying what becomes of the runner's job if it runs one. */
function question(action: 'Stop' | 'Delete'): string {
  const warning = jobWarning(props.runner)
  return warning === null ? `${action} ${props.runner.name}?` : `${action} ${props.runner.name}? ${warning}`
}

/** Whether a question is being asked that warns of a job: a sentence, which is given a line of its own. */
const warning = computed(() => (confirming.value || stopping.value) && isBusy(props.runner))
</script>

<template>
  <li class="row" :class="`row--${health}`">
    <StatusLamp :health="health" />

    <div class="identity">
      <h3 class="name">{{ runner.name }}</h3>
      <p class="status">{{ statusText(runner) }}</p>
      <p v-if="runner.registration_failed" class="why soft">Its logs say why</p>
    </div>

    <div class="serves">
      <p>
        <span v-if="runner.repository !== null">{{ runner.repository }}</span>
        <span v-else class="soft">Every repository</span>
        <span v-if="runner.lifecycle === 'ephemeral'" class="soft">, one job at a time</span>
      </p>
      <p v-if="limits !== null" class="limits soft">{{ limits }}</p>
      <p v-if="runner.docker === 'host'" class="engine soft">Its jobs use this host’s Docker</p>
      <p v-else-if="runner.docker === 'own'" class="engine soft">Its jobs use a Docker of its own</p>
      <p v-if="runner.host_gpu" class="gpu soft">Its jobs use this host’s GPUs</p>
      <p v-if="runner.replace" class="replace soft">Replaced by a new runner after each job</p>
      <p v-if="github !== null" class="github soft">{{ github }}</p>
    </div>

    <ul class="labels" aria-label="Labels">
      <li v-for="label in runner.labels" :key="label" class="label mono">{{ label }}</li>
    </ul>

    <p class="created soft">Created {{ createdAgo(runner) }}</p>

    <div class="actions" :class="{ 'actions--warning': warning }">
      <template v-if="confirming">
        <span class="confirm">{{ question('Delete') }}</span>
        <button class="button button--danger" type="button" :disabled="busy" @click="remove">Delete</button>
        <button class="button" type="button" @click="confirming = false">Keep</button>
      </template>
      <template v-else-if="stopping">
        <span class="confirm">{{ question('Stop') }}</span>
        <button class="button button--danger" type="button" :disabled="busy" @click="stop">Stop</button>
        <button class="button" type="button" @click="stopping = false">Keep running</button>
      </template>
      <template v-else>
        <button v-if="canStop(runner)" class="button" type="button" :disabled="busy" @click="askToStop">
          Stop
        </button>
        <button v-if="canStart(runner)" class="button" type="button" :disabled="busy" @click="emit('start', runner)">
          Start
        </button>
        <button class="button" type="button" :data-logs-of="runner.id" @click="emit('logs', runner)">Logs</button>
        <button class="button button--danger" type="button" :disabled="busy" @click="confirming = true">
          Delete
        </button>
      </template>
    </div>
  </li>
</template>

<style scoped>
.row {
  display: grid;
  grid-template-columns: auto minmax(10rem, 1.4fr) minmax(8rem, 1fr) minmax(6rem, 1fr) auto auto;
  align-items: center;
  gap: var(--space-2) var(--space-4);
  padding: var(--space-3) var(--space-4);
  border-top: 1px solid var(--rule);
}

.row:first-child {
  border-top: none;
}

.name {
  font-size: var(--text-name);
  font-weight: 600;
  line-height: 1.3;
  overflow-wrap: anywhere;
}

.status,
.why,
.serves,
.created,
.confirm {
  font-size: var(--text-small);
}

.status {
  color: var(--ink-soft);
  overflow-wrap: anywhere;
}

.row--down .status,
.row--trouble .status {
  color: var(--danger-ink);
  font-weight: 600;
}

.soft {
  color: var(--ink-soft);
}

.labels {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-1);
  margin: 0;
  padding: 0;
  list-style: none;
}

.label {
  padding: 0 var(--space-2);
  border: 1px solid var(--rule);
  border-radius: var(--radius-control);
  font-size: var(--text-small);
  line-height: 1.6;
}

.actions {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: var(--space-2);
}

/* A question that warns of a job is a sentence: under the runner, on a
   line of its own, it leaves the rest of the row where it was. */
.actions--warning {
  grid-column: 2 / -1;
}

.actions .button {
  flex: none;
}

@media (max-width: 52rem) {
  .row {
    grid-template-columns: auto 1fr;
  }

  .row > :not(.lamp) {
    grid-column: 2;
  }

  .actions {
    flex-wrap: wrap;
    justify-content: flex-start;
  }

  /* Stacked, a runner without labels leaves no gap where they would be. */
  .labels:empty {
    display: none;
  }
}
</style>
