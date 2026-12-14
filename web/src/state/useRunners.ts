import { onScopeDispose, reactive, ref, watch } from 'vue'

import { asGatewayError, type GatewayError, type RunnersGateway } from '../core/gateway'
import {
  isFiltering,
  type NewRunner,
  repositoriesOf,
  type Runner,
  type RunnerFilters,
  type RunnerImage,
} from '../core/runner'

/** How often the panel asks for runners again, so their states stay current. */
export const POLL_EVERY_MS = 5_000

/** How often the panel asks for the images again, while one of them is being pulled. */
export const IMAGE_POLL_EVERY_MS = 1_000

function noFilters(): Required<RunnerFilters> {
  return { owner: '', repository: '', scope: '', status: '', label: '', q: '' }
}

/**
 * The panel's state: the runners the filters match, every runner (for the
 * summary and the filters' options), the images runners can be created
 * from, and what is under way. Kept current by asking again every
 * `pollEvery` milliseconds, until the scope it was created in ends. The
 * images are asked for again only while one of them is being pulled,
 * every `imagePollEvery` milliseconds.
 */
export function useRunners(gateway: RunnersGateway, pollEvery = POLL_EVERY_MS, imagePollEvery = IMAGE_POLL_EVERY_MS) {
  const shown = ref<Runner[]>([])
  const all = ref<Runner[]>([])
  const images = ref<RunnerImage[]>([])
  /** Whether the panel has an account on GitHub, so a runner needs no token given. */
  const account = ref(false)
  const filters = reactive(noFilters())
  const loading = ref(true)
  /** Why the runners could not be loaded the last time they were asked for. */
  const loadError = ref<GatewayError | null>(null)
  /** Why the last thing done to a runner failed, until it is dismissed. */
  const notice = ref<string | null>(null)
  /** The runners something is being done to. */
  const busy = reactive(new Set<string>())

  // Each refresh is numbered, and only the latest one's answer is kept:
  // filters changed while a list was on its way make that list stale.
  let latest = 0

  async function refresh(): Promise<void> {
    const mine = ++latest
    const filtering = isFiltering(filters)
    try {
      const [every, matching] = await Promise.all([
        gateway.listRunners(),
        filtering ? gateway.listRunners({ ...filters }) : Promise.resolve(null),
      ])
      if (mine !== latest) return
      all.value = every
      shown.value = matching ?? every
      loadError.value = null
    } catch (error) {
      if (mine === latest) loadError.value = asGatewayError(error)
    } finally {
      if (mine === latest) loading.value = false
    }
  }

  // Each asking for the images is numbered, as each refresh is: an answer
  // sent for before a pull was asked for says nothing of that pull, and
  // must not be taken for how it ended.
  let latestImages = 0
  let nextImages: ReturnType<typeof setTimeout> | undefined
  let ended = false
  /** Who waits for the pull of an image to end, by the image's key. */
  const awaited: { key: string; tell: (image: RunnerImage | undefined) => void }[] = []

  async function loadImages(): Promise<void> {
    const mine = ++latestImages
    clearTimeout(nextImages)
    try {
      const answered = await gateway.listImages()
      if (mine !== latestImages) return
      images.value = answered
    } catch (error) {
      if (mine !== latestImages) return
      loadError.value = asGatewayError(error)
    }
    followPulls()
  }

  /**
   * Tells whoever waits for a pull that it has ended, and asks for the
   * images again in a while if one is still being pulled: only then is
   * there anything about them to keep current.
   */
  function followPulls(): void {
    for (const waiting of awaited.splice(0)) {
      const image = images.value.find((image) => image.key === waiting.key)
      if (image?.pull?.status === 'pulling') awaited.push(waiting)
      else waiting.tell(image)
    }
    if (!ended && images.value.some((image) => image.pull?.status === 'pulling')) {
      nextImages = setTimeout(() => void loadImages(), imagePollEvery)
    }
  }

  /**
   * Has an image pulled, and answers it once its pull has ended, as it
   * then is: there or not, and with why if the pull failed. Meanwhile
   * `images` says how far along the pull is. Fails as the gateway does
   * when the pull cannot be asked for.
   */
  async function pullImage(key: string): Promise<RunnerImage> {
    const pulling = await gateway.pullImage(key)
    latestImages += 1
    clearTimeout(nextImages)
    images.value = images.value.some((image) => image.key === key)
      ? images.value.map((image) => (image.key === key ? pulling : image))
      : [...images.value, pulling]
    return new Promise((resolve) => {
      // An image no longer listed is one the panel no longer has.
      awaited.push({ key, tell: (image) => resolve(image ?? { ...pulling, present: false, pull: null }) })
      followPulls()
    })
  }

  /**
   * Whether the panel has an account on GitHub. Taken for none when it
   * cannot be asked: the form then asks for a token, which always works.
   */
  async function loadAccount(): Promise<void> {
    try {
      const forges = await gateway.listForges()
      account.value = forges.some((forge) => forge.forge === 'github' && forge.account)
    } catch {
      account.value = false
    }
  }

  async function act(runner: Runner, action: (id: string) => Promise<unknown>): Promise<void> {
    busy.add(runner.id)
    try {
      await action(runner.id)
    } catch (error) {
      notice.value = asGatewayError(error).message
    } finally {
      busy.delete(runner.id)
    }
    await refresh()
  }

  /** Creates a runner. Fails as the gateway does, for the form to show why. */
  async function create(newRunner: NewRunner): Promise<Runner> {
    const runner = await gateway.createRunner(newRunner)
    await refresh()
    return runner
  }

  function clearFilters(): void {
    Object.assign(filters, noFilters())
  }

  // A repository chosen for an owner no longer chosen would match nothing.
  watch(
    () => filters.owner,
    (owner) => {
      if (filters.repository && !repositoriesOf(all.value, owner).includes(filters.repository)) {
        filters.repository = ''
      }
    },
  )
  watch(filters, () => void refresh(), { deep: true })

  void refresh()
  void loadImages()
  void loadAccount()
  const poll = setInterval(() => void refresh(), pollEvery)
  onScopeDispose(() => clearInterval(poll))
  onScopeDispose(() => {
    ended = true
    clearTimeout(nextImages)
  })

  return {
    shown,
    all,
    images,
    filters,
    loading,
    loadError,
    notice,
    busy,
    refresh,
    create,
    clearFilters,
    start: (runner: Runner) => act(runner, (id) => gateway.startRunner(id)),
    stop: (runner: Runner) => act(runner, (id) => gateway.stopRunner(id)),
    remove: (runner: Runner) => act(runner, (id) => gateway.deleteRunner(id)),
    dismissNotice: () => {
      notice.value = null
    },
    account,
    refreshImages: loadImages,
    pullImage,
  }
}

export type RunnersState = ReturnType<typeof useRunners>
