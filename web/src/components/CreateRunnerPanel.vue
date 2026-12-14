<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, reactive, ref, useId, watch } from 'vue'

import { GatewayError } from '../core/gateway'
import type { DockerAccess, Lifecycle, NewRunner, Runner, RunnerImage } from '../core/runner'

const props = defineProps<{
  images: RunnerImage[]
  /** Creates the runner; fails as the gateway does when it cannot. */
  create: (runner: NewRunner) => Promise<Runner>
  /** Whether the panel has an account on GitHub, and so can ask it for a runner's token. */
  account?: boolean
  /**
   * Has an image pulled, and answers it once its pull has ended, as it
   * then is; fails as the gateway does when the pull cannot be asked for.
   * Meanwhile `images` says how far along the pull is.
   */
  pullImage: (key: string) => Promise<RunnerImage>
}>()
const emit = defineEmits<{ created: [Runner]; close: [] }>()

type Field = 'url' | 'token' | 'name' | 'labels' | 'lifecycle' | 'cpus' | 'memory' | 'image' | 'replace'

/** The fields the API names, as it names them, and the inputs they are. */
const fieldNamed: Record<string, Field> = {
  URL: 'url',
  'registration token': 'token',
  'runner name': 'name',
  label: 'labels',
  lifecycle: 'lifecycle',
  'CPU limit': 'cpus',
  'memory limit': 'memory',
  image: 'image',
  replacement: 'replace',
}

const form = reactive({
  url: '',
  token: '',
  name: '',
  labels: '',
  lifecycle: 'persistent' as Lifecycle,
  cpus: '',
  memory: '',
  docker: 'none' as DockerAccess,
  hostGpu: false,
  image: props.images[0]?.key ?? '',
  replace: false,
})
const fieldErrors = reactive<Partial<Record<Field, string>>>({})
const formError = ref<string | null>(null)
const pending = ref(false)
const firstField = ref<HTMLInputElement | null>(null)
const id = useId()

const chosenImage = computed(() => props.images.find((image) => image.key === form.image))

/** The chosen image's pull, while it is under way. */
const pulling = computed(() => {
  const pull = chosenImage.value?.pull
  return pull?.status === 'pulling' ? pull : null
})
/** Why a pull this form asked for could not be asked for, or what came of one that left nothing. */
const pullProblem = ref<string | null>(null)
/** Why the chosen image is not pulled, when its last pull failed. */
const pullFailure = computed(() => {
  if (pullProblem.value !== null) return pullProblem.value
  const pull = chosenImage.value?.pull
  return pull?.status === 'failed' ? sentence(pull.error) : null
})
/** Whether an update this form asked for has ended well. */
const updated = ref(false)
/**
 * What a screen reader is told of a pull: that it began, each quarter it
 * passes, not every step the bar takes, and that an update is done. Said
 * in one place that is there all along, as what is announced must be.
 */
const pullAnnouncement = computed(() => {
  if (pulling.value === null) return updated.value ? 'The image is up to date.' : ''
  const quarter = Math.floor((pulling.value.progress ?? 0) / 25) * 25
  return quarter === 0 ? 'Pulling the image.' : `Pulling the image: ${quarter}%.`
})
let closed = false

onMounted(() => firstField.value?.focus())
onBeforeUnmount(() => {
  closed = true
})

// The images may come to be known only once the form is open.
watch(
  () => props.images,
  (images) => {
    if (form.image === '' && images[0] !== undefined) form.image = images[0].key
  },
)
// What was said of one image's pull is not said of another's.
watch(
  () => form.image,
  () => {
    pullProblem.value = null
    updated.value = false
  },
)

/** Has an image pulled, and answers it once its pull has ended, as it then is. */
async function pull(image: RunnerImage): Promise<RunnerImage> {
  pullProblem.value = null
  updated.value = false
  const pulled = await props.pullImage(image.key)
  // Ended, with neither the image nor a reason: the panel's server forgot the pull.
  if (!pulled.present && pulled.pull === null) {
    pullProblem.value = 'The pull stopped before the image was there: the panel’s server may have been restarted.'
  }
  return pulled
}

/**
 * Whether a runner can be created from the chosen image now: at once
 * when Docker has it, or once it is pulled, when Docker lacks it or is
 * pulling it already. A form closed meanwhile creates nothing.
 */
async function imageIsThere(): Promise<boolean> {
  const image = chosenImage.value
  if (image === undefined || (image.present && pulling.value === null)) return true
  return (await pull(image)).present && !closed
}

/** Has the chosen image pulled again, for what its tag names by now. */
async function updateImage() {
  const image = chosenImage.value
  if (image === undefined) return
  try {
    const pulled = await pull(image)
    updated.value = pulled.present && pulled.pull === null
  } catch (error) {
    pullProblem.value = sentence(error instanceof Error ? error.message : String(error))
  }
}

async function submit() {
  pending.value = true
  formError.value = null
  for (const field of Object.keys(fieldErrors) as Field[]) delete fieldErrors[field]
  try {
    if (!(await imageIsThere())) return
    const asked: NewRunner = {
      url: form.url,
      token: form.token,
      name: form.name,
      labels: form.labels.split(/[\s,]+/).filter((label) => label !== ''),
      lifecycle: form.lifecycle,
      image: form.image,
    }
    // A limit left blank is no limit.
    if (form.cpus.trim() !== '') asked.cpus = form.cpus.trim()
    if (form.memory.trim() !== '') asked.memory = form.memory.trim()
    if (form.docker !== 'none') asked.docker = form.docker
    if (form.hostGpu) asked.host_gpu = true
    // Only a runner taking one job is replaced, and only by a panel with an account.
    if (form.replace && form.lifecycle === 'ephemeral' && props.account) asked.replace = true
    const runner = await props.create(asked)
    emit('created', runner)
  } catch (error) {
    const field = error instanceof GatewayError && error.field !== null ? fieldNamed[error.field] : undefined
    const message = error instanceof Error ? error.message : String(error)
    if (field === undefined) formError.value = sentence(message)
    else fieldErrors[field] = sentence(message.replace(/^invalid [^:]+: /, ''))
  } finally {
    pending.value = false
  }
}

/** A message as a sentence: capitalized, and ending with a full stop. */
function sentence(message: string): string {
  const text = message.charAt(0).toUpperCase() + message.slice(1)
  return /[.?!]$/.test(text) ? text : `${text}.`
}
</script>

<template>
  <div class="backdrop">
    <section
      class="panel"
      role="dialog"
      aria-modal="true"
      :aria-labelledby="`${id}-title`"
      @keydown.esc="emit('close')"
    >
      <h2 :id="`${id}-title`" class="title">New runner</h2>

      <form novalidate @submit.prevent="submit">
        <p v-if="formError" class="form-error" role="alert">{{ formError }}</p>

        <div class="field">
          <label :for="`${id}-url`">Repository or owner URL</label>
          <input
            :id="`${id}-url`"
            ref="firstField"
            v-model="form.url"
            type="url"
            required
            placeholder="https://github.com/owner/repository"
            :aria-invalid="fieldErrors.url !== undefined"
            :aria-describedby="`${id}-url-hint`"
          />
          <p v-if="fieldErrors.url" class="error" role="alert">{{ fieldErrors.url }}</p>
          <p :id="`${id}-url-hint`" class="hint">
            A repository’s URL for a runner of that repository; an organization’s for a runner of every repository
            it owns. GitHub shares no runner across a personal account’s repositories.
          </p>
        </div>

        <div class="field">
          <label :for="`${id}-token`">Registration token</label>
          <input
            :id="`${id}-token`"
            v-model="form.token"
            type="password"
            :required="!account"
            autocomplete="off"
            spellcheck="false"
            :aria-invalid="fieldErrors.token !== undefined"
            :aria-describedby="`${id}-token-hint`"
          />
          <p v-if="fieldErrors.token" class="error" role="alert">{{ fieldErrors.token }}</p>
          <p :id="`${id}-token-hint`" class="hint">
            <template v-if="account">Leave empty to have the panel ask GitHub for one. To give one yourself: </template>
            On GitHub, under Settings › Actions › Runners › New self-hosted runner, for the repository or the
            organization. It expires an hour after GitHub shows it.
          </p>
        </div>

        <div class="field">
          <label :for="`${id}-name`">Name</label>
          <input
            :id="`${id}-name`"
            v-model="form.name"
            type="text"
            required
            autocomplete="off"
            spellcheck="false"
            placeholder="builder-1"
            :aria-invalid="fieldErrors.name !== undefined"
            :aria-describedby="`${id}-name-hint`"
          />
          <p v-if="fieldErrors.name" class="error" role="alert">{{ fieldErrors.name }}</p>
          <p :id="`${id}-name-hint`" class="hint">What GitHub lists it as: letters, digits, -, _ and .</p>
        </div>

        <div class="field">
          <label :for="`${id}-labels`">Labels</label>
          <input
            :id="`${id}-labels`"
            v-model="form.labels"
            type="text"
            autocomplete="off"
            spellcheck="false"
            placeholder="gpu, large"
            :aria-invalid="fieldErrors.labels !== undefined"
            :aria-describedby="`${id}-labels-hint`"
          />
          <p v-if="fieldErrors.labels" class="error" role="alert">{{ fieldErrors.labels }}</p>
          <p :id="`${id}-labels-hint`" class="hint">
            Extra labels to pick it by in <code>runs-on</code>, separated by commas. GitHub gives every runner
            <code>self-hosted</code>, its OS and its architecture on its own.
          </p>
        </div>

        <fieldset class="field">
          <legend>Jobs</legend>
          <label class="choice">
            <input v-model="form.lifecycle" type="radio" name="lifecycle" value="persistent" />
            <span>
              <strong>Job after job</strong>
              <span class="hint">Keeps taking jobs until it is stopped.</span>
            </span>
          </label>
          <label class="choice">
            <input v-model="form.lifecycle" type="radio" name="lifecycle" value="ephemeral" />
            <span>
              <strong>One job</strong>
              <span class="hint">Takes a single job and stops, so no job ever runs where another ran.</span>
            </span>
          </label>
          <p v-if="fieldErrors.lifecycle" class="error" role="alert">{{ fieldErrors.lifecycle }}</p>
        </fieldset>

        <fieldset v-if="account && form.lifecycle === 'ephemeral'" class="field">
          <legend>After its job</legend>
          <label class="choice">
            <input v-model="form.replace" type="checkbox" :aria-describedby="`${id}-replace-hint`" />
            <span>
              <strong>Replace it with a new runner</strong>
              <span :id="`${id}-replace-hint`" class="hint">
                So there is always one to take the next job, each in a container no job has run in. The panel asks
                GitHub for each new runner’s token. Delete the runner to end it.
              </span>
            </span>
          </label>
          <p v-if="fieldErrors.replace" class="error" role="alert">{{ fieldErrors.replace }}</p>
        </fieldset>

        <fieldset class="field" :aria-describedby="`${id}-limits-hint`">
          <legend>Limits</legend>
          <div class="pair">
            <div class="part">
              <label :for="`${id}-cpus`">CPUs</label>
              <input
                :id="`${id}-cpus`"
                v-model="form.cpus"
                type="text"
                inputmode="decimal"
                autocomplete="off"
                spellcheck="false"
                placeholder="No limit"
                :aria-invalid="fieldErrors.cpus !== undefined"
                :aria-describedby="`${id}-cpus-hint`"
              />
              <p :id="`${id}-cpus-hint`" class="hint">Such as 2 or 0.5.</p>
            </div>
            <div class="part">
              <label :for="`${id}-memory`">Memory</label>
              <input
                :id="`${id}-memory`"
                v-model="form.memory"
                type="text"
                autocomplete="off"
                spellcheck="false"
                placeholder="No limit"
                :aria-invalid="fieldErrors.memory !== undefined"
                :aria-describedby="`${id}-memory-hint`"
              />
              <p :id="`${id}-memory-hint`" class="hint">Such as 4g or 512m.</p>
            </div>
          </div>
          <p v-if="fieldErrors.cpus" class="error" role="alert">{{ fieldErrors.cpus }}</p>
          <p v-if="fieldErrors.memory" class="error" role="alert">{{ fieldErrors.memory }}</p>
          <p :id="`${id}-limits-hint`" class="hint">
            What the runner and its jobs may use of this host. Left empty, they may use all of it.
          </p>
        </fieldset>

        <fieldset class="field">
          <legend>Docker</legend>
          <label class="choice">
            <input v-model="form.docker" type="radio" name="docker" value="none" />
            <span>
              <strong>No Docker</strong>
              <span class="hint">Its jobs cannot build images or run containers.</span>
            </span>
          </label>
          <label class="choice">
            <input v-model="form.docker" type="radio" name="docker" value="own" />
            <span>
              <strong>A Docker of its own</strong>
              <span class="hint">
                An engine beside the runner, for its jobs alone, deleted with it: they can build images, run
                containers, and use <code>container:</code> and <code>services:</code>. Every such runner pulls its
                images anew. The engine runs privileged: it keeps jobs out of this host’s containers, not off this
                host, so still only for workflows you trust.
              </span>
            </span>
          </label>
          <label class="choice">
            <input v-model="form.docker" type="radio" name="docker" value="host" />
            <span>
              <strong>This host’s Docker</strong>
              <span class="hint">
                Its jobs use the engine this host runs on, and every container and image on it. They then control
                this host as root does: only for repositories whose every workflow you trust.
              </span>
            </span>
          </label>
        </fieldset>

        <fieldset class="field">
          <legend>GPU</legend>
          <label class="choice">
            <input v-model="form.hostGpu" type="checkbox" :aria-describedby="`${id}-gpu-hint`" />
            <span>
              <strong>Give its jobs this host’s GPUs</strong>
              <span :id="`${id}-gpu-hint`" class="hint">
                So they can render, encode video and compute on them. Creating the runner fails if this host has no
                GPU to give.
              </span>
            </span>
          </label>
        </fieldset>

        <div v-if="images.length > 1" class="field">
          <label :for="`${id}-image`">Image</label>
          <select :id="`${id}-image`" v-model="form.image" :aria-invalid="fieldErrors.image !== undefined">
            <option v-for="image in images" :key="image.key" :value="image.key">{{ image.description }}</option>
          </select>
          <p v-if="fieldErrors.image" class="error" role="alert">{{ fieldErrors.image }}</p>
        </div>
        <div v-if="chosenImage" class="image">
          <p v-if="chosenImage.present" class="hint">
            Runs <code>{{ chosenImage.image }}</code>, which Docker has.
          </p>
          <p v-else class="hint">
            Runs <code>{{ chosenImage.image }}</code>, which Docker does not have yet. <strong>Create runner</strong>
            pulls it first, which takes a few minutes the first time.
          </p>

          <div v-if="pulling" class="pull">
            <label :for="`${id}-pull`">
              {{ pulling.progress === null ? 'Pulling the image…' : `Pulling the image: ${pulling.progress}%` }}
            </label>
            <progress :id="`${id}-pull`" max="100" :value="pulling.progress ?? undefined" />
            <p class="hint">Closing this form does not stop the pull.</p>
          </div>
          <p v-else-if="pullFailure" class="error" role="alert">
            {{ pullFailure }}
            <template v-if="chosenImage.present">
              Runners are still created from the image Docker has. Choose Update image to try again.
            </template>
            <template v-else>
              Check that this host reaches the image’s registry, then choose Create runner to try again.
            </template>
          </p>
          <p v-else-if="updated" class="hint" aria-hidden="true">The image is up to date.</p>

          <div v-if="chosenImage.present && !pulling" class="update">
            <button
              class="button"
              type="button"
              :disabled="pending"
              :aria-describedby="`${id}-update-hint`"
              @click="updateImage"
            >
              Update image
            </button>
            <p :id="`${id}-update-hint`" class="hint">
              Pulls the image again, for what its tag names by now. Runners already created keep the image they were
              created from, until they are deleted and created again.
            </p>
          </div>

          <p class="visually-hidden" role="status">{{ pullAnnouncement }}</p>
        </div>
        <p v-if="images.length <= 1 && fieldErrors.image" class="error" role="alert">{{ fieldErrors.image }}</p>

        <div class="buttons">
          <button class="button button--primary" type="submit" :disabled="pending">
            {{ pending ? (pulling ? 'Pulling the image…' : 'Creating runner…') : 'Create runner' }}
          </button>
          <button class="button" type="button" @click="emit('close')">Cancel</button>
        </div>
      </form>
    </section>
  </div>
</template>

<style scoped>
.backdrop {
  position: fixed;
  inset: 0;
  display: flex;
  justify-content: flex-end;
  background: var(--scrim);
  z-index: 10;
}

.panel {
  width: min(32rem, 100%);
  height: 100%;
  overflow-y: auto;
  padding: var(--space-6);
  background: var(--rack);
  border-left: 1px solid var(--rule);
  animation: slide-in 180ms ease-out;
}

.title {
  margin-bottom: var(--space-6);
  font-size: var(--text-owner);
  font-weight: 700;
}

.field {
  display: grid;
  gap: var(--space-1);
  margin: 0 0 var(--space-6);
  padding: 0;
  border: none;
}

label,
legend {
  font-weight: 600;
}

legend {
  margin-bottom: var(--space-2);
  padding: 0;
}

input[type='url'],
input[type='password'],
input[type='text'],
select {
  min-height: 2.5rem;
  padding: 0 var(--space-3);
  border: 1px solid var(--rule);
  border-radius: var(--radius-control);
  background: var(--field);
}

input[aria-invalid='true'],
select[aria-invalid='true'] {
  border-color: var(--danger-ink);
}

.hint {
  color: var(--ink-soft);
  font-size: var(--text-small);
  font-weight: 400;
  max-width: 34rem;
}

.error,
.form-error {
  color: var(--danger-ink);
  font-size: var(--text-small);
  font-weight: 600;
}

.form-error {
  margin-bottom: var(--space-4);
}

.choice {
  display: flex;
  gap: var(--space-3);
  align-items: baseline;
  margin-bottom: var(--space-2);
  font-weight: 400;
}

.choice > span {
  display: grid;
}

.pair {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: var(--space-3);
}

.part {
  display: grid;
  gap: var(--space-1);
  align-content: start;
}

.buttons {
  display: flex;
  gap: var(--space-2);
  margin-top: var(--space-6);
}

.image,
.pull,
.update {
  display: grid;
  gap: var(--space-2);
}

.update {
  justify-items: start;
}

/* The bar is steel and ink, like everything that is not a status lamp. */
progress {
  appearance: none;
  display: block;
  width: 100%;
  height: 0.5rem;
  overflow: hidden;
  border: 1px solid var(--rule);
  border-radius: var(--radius-control);
  background: var(--field);
}

progress::-webkit-progress-bar {
  background: transparent;
}

progress::-webkit-progress-value {
  background: var(--ink-soft);
}

progress::-moz-progress-bar {
  background: var(--ink-soft);
}

/* How far along is not known yet: a band that moves says only that the pull goes on. */
progress:indeterminate {
  background: linear-gradient(90deg, var(--field) 40%, var(--ink-soft) 40% 60%, var(--field) 60%) 0 0 / 300% 100%;
  animation: sweep 1.8s linear infinite;
}

progress:indeterminate::-moz-progress-bar {
  background: transparent;
}

@keyframes sweep {
  from {
    background-position: 100% 0;
  }

  to {
    background-position: 0 0;
  }
}

@keyframes slide-in {
  from {
    transform: translateX(2rem);
    opacity: 0;
  }
}
</style>
