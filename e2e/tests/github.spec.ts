/**
 * A panel with an account on GitHub: a second panel on the same Docker,
 * given a token and, for GitHub's API, a stand-in (fake-github/) that
 * issues registration tokens, lists the runners a test has it list, and
 * writes down what it is asked. What the panel asks GitHub is read
 * there; what a runner registered with, in its own container.
 */
import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

import { containerOf, docker, fileIn, owner, ownPanel, panelUrl, row, type Runner } from '../support'

/** The panel with an account on GitHub, and the stand-in it asks. */
const panel = 'http://127.0.0.1:18092'
const github = 'http://127.0.0.1:18094'
/** The token the panel is given, in compose.yaml. */
const bearer = 'Bearer e2e-github-token'

const repository = { url: `https://github.com/${owner.mine}/mindweaver`, scope: `repos/${owner.mine}/mindweaver` }
const organization = { url: `https://github.com/${owner.mine}`, scope: `orgs/${owner.mine}` }

interface Asked {
  method: string
  path: string
  authorization: string
}

interface Listed {
  id: number
  name: string
  status: string
  busy: boolean
}

/** The tests' runners, as the panel with an account answers them. */
async function runners(request: APIRequestContext): Promise<(Runner & { replace: boolean })[]> {
  const all = (await (await request.get(`${panel}/api/runners`)).json()) as (Runner & { replace: boolean })[]
  return all.filter((runner) => runner.owner.startsWith('e2e-'))
}

async function runnerNamed(request: APIRequestContext, name: string) {
  return (await runners(request)).find((runner) => runner.name === name)
}

/** Creates a runner through the API of the panel with an account. */
async function create(request: APIRequestContext, runner: Record<string, unknown>): Promise<Runner> {
  const response = await request.post(`${panel}/api/runners`, { data: runner })
  if (response.status() !== 201) throw new Error(`creating ${String(runner.name)}: ${await response.text()}`)
  return (await response.json()) as Runner
}

/**
 * Deletes every runner the tests created. After one replaced after each
 * job, it looks again a moment later, until none comes back: its
 * replacement may have been on its way while it was deleted.
 */
async function deleteTestRunners(request: APIRequestContext): Promise<void> {
  for (let lookAgain = false; ; ) {
    const left = await runners(request)
    if (left.length === 0 && !lookAgain) return
    for (const runner of left) await request.delete(`${panel}/api/runners/${runner.id}`)
    lookAgain = left.some((runner) => runner.replace)
    if (lookAgain) await new Promise((resolve) => setTimeout(resolve, 1_500))
  }
}

/** What the panel asked GitHub, in order. */
async function asked(request: APIRequestContext): Promise<Asked[]> {
  return (await (await request.get(`${github}/_fake/asked`)).json()) as Asked[]
}

/** Has GitHub list `listed` for a scope, and nothing else. */
async function githubLists(
  request: APIRequestContext,
  scope: string,
  listed: { name: string; status?: 'online' | 'offline'; busy?: boolean }[],
): Promise<Listed[]> {
  return (await (await request.put(`${github}/_fake/runners/${scope}`, { data: listed })).json()) as Listed[]
}

async function listedOnGithub(request: APIRequestContext, scope: string): Promise<Listed[]> {
  return (await (await request.get(`${github}/_fake/runners/${scope}`)).json()) as Listed[]
}

async function openForm(page: Page, at = panel) {
  await page.goto(at)
  await page.getByRole('banner').getByRole('button', { name: 'New runner' }).click()
  return page.getByRole('dialog', { name: 'New runner' })
}

/** The token a runner's container was created to register with. */
function tokenOf(runner: Runner): string {
  const environment = JSON.parse(docker('inspect', '--format', '{{json .Config.Env}}', containerOf(runner))) as string[]
  return environment.find((variable) => variable.startsWith('RUNNER_TOKEN='))!.slice('RUNNER_TOKEN='.length)
}

test.skip(!ownPanel, 'needs the panel with an account on GitHub, which the tests start')

test.beforeAll(async ({ request }) => {
  await expect
    .poll(async () => (await request.get(`${panel}/api/health`).catch(() => null))?.ok() ?? false, { timeout: 60_000 })
    .toBe(true)
  await expect.poll(async () => (await request.get(`${github}/_fake/asked`).catch(() => null))?.ok() ?? false).toBe(true)
})

test.beforeEach(async ({ request }) => {
  await deleteTestRunners(request)
  await request.delete(`${github}/_fake`)
})

test.afterAll(async ({ request }) => {
  await deleteTestRunners(request)
})

test('says the panel has an account on GitHub, and the one without that it has none', async ({ request }) => {
  expect(await (await request.get(`${panel}/api/forges`)).json()).toEqual([{ forge: 'github', account: true }])
  expect(await (await request.get(`${panelUrl}/api/forges`)).json()).toEqual([{ forge: 'github', account: false }])
})

test('creates a runner given no token, with one the panel asks GitHub for', async ({ page, request }) => {
  const form = await openForm(page)
  await expect(form).toContainText('Leave empty to have the panel ask GitHub for one.')
  await form.getByLabel('Repository or owner URL').fill(repository.url)
  await form.getByLabel('Name', { exact: true }).fill('tokenless')
  await form.getByRole('button', { name: 'Create runner' }).click()

  await expect(page.getByRole('status')).toContainText('Created tokenless.')
  await expect(row(page, owner.mine, 'tokenless')).toContainText('Running')
  const runner = (await runnerNamed(request, 'tokenless'))!
  await expect.poll(() => fileIn(runner, 'run.env')).toContain('RUNNER_NAME=tokenless')
  const args = fileIn(runner, 'config.args').trim().split('\n')
  expect(args[args.indexOf('--token') + 1]).toMatch(/^FAKE-REGISTRATION-TOKEN-\d+$/)
  expect(await asked(request)).toContainEqual({
    method: 'POST',
    path: `/${repository.scope}/actions/runners/registration-token`,
    authorization: bearer,
  })
})

test('asks GitHub for an organization’s token for a runner of every repository of an owner', async ({ request }) => {
  const runner = await create(request, { url: organization.url, name: 'shared' })

  expect(tokenOf(runner)).toMatch(/^FAKE-REGISTRATION-TOKEN-\d+$/)
  expect(await asked(request)).toContainEqual({
    method: 'POST',
    path: `/${organization.scope}/actions/runners/registration-token`,
    authorization: bearer,
  })
})

test('registers a runner with the token the form gives, and asks GitHub for none', async ({ page, request }) => {
  const form = await openForm(page)
  await form.getByLabel('Repository or owner URL').fill(repository.url)
  await form.getByLabel('Registration token').fill('E2E-TOKEN-OF-MY-OWN')
  await form.getByLabel('Name', { exact: true }).fill('given')
  await form.getByRole('button', { name: 'Create runner' }).click()

  await expect(row(page, owner.mine, 'given')).toContainText('Running')
  const runner = (await runnerNamed(request, 'given'))!
  await expect.poll(() => fileIn(runner, 'config.args')).toContain('E2E-TOKEN-OF-MY-OWN')
  expect((await asked(request)).filter((request) => request.method === 'POST')).toEqual([])
})

test('offers neither on a panel without an account', async ({ page }) => {
  const form = await openForm(page, panelUrl)
  await form.getByRole('radio', { name: /One job/ }).check()

  await expect(form.getByLabel('Registration token')).toHaveAttribute('required')
  await expect(form).not.toContainText('Leave empty')
  await expect(form.getByRole('checkbox', { name: /Replace it with a new runner/ })).toHaveCount(0)
})

test('shows what GitHub says of each runner, beside what its container does', async ({ page, request }) => {
  await githubLists(request, repository.scope, [
    { name: 'idle' },
    { name: 'busy', busy: true },
    { name: 'away', status: 'offline' },
    { name: 'someone-elses' },
  ])
  for (const name of ['idle', 'busy', 'away', 'unknown']) {
    await create(request, { url: repository.url, name, token: 'E2E-REGISTRATION-TOKEN' })
  }

  await page.goto(panel)

  await expect(row(page, owner.mine, 'idle')).toContainText('Idle on GitHub')
  await expect(row(page, owner.mine, 'busy')).toContainText('Busy on GitHub')
  await expect(row(page, owner.mine, 'away')).toContainText('Offline on GitHub')
  await expect(row(page, owner.mine, 'unknown')).toContainText('Not registered on GitHub')
  // Its container runs all the same: the two are told apart.
  await expect(row(page, owner.mine, 'away')).toContainText('Running')
  expect(await asked(request)).toContainEqual({
    method: 'GET',
    path: `/${repository.scope}/actions/runners?per_page=100&page=1`,
    authorization: bearer,
  })
})

test('says nothing of GitHub on a panel without an account', async ({ page, request }) => {
  await create(request, { url: repository.url, name: 'builder', token: 'E2E-REGISTRATION-TOKEN' })

  await page.goto(panelUrl)

  await expect(row(page, owner.mine, 'builder')).toContainText('Running')
  await expect(row(page, owner.mine, 'builder')).not.toContainText('GitHub')
})

test('removes a deleted runner from GitHub', async ({ page, request }) => {
  const [listed] = await githubLists(request, repository.scope, [{ name: 'builder' }, { name: 'kept' }])
  await create(request, { url: repository.url, name: 'builder', token: 'E2E-REGISTRATION-TOKEN' })
  await page.goto(panel)
  const builder = row(page, owner.mine, 'builder')
  await expect(builder).toContainText('Idle on GitHub')

  await builder.getByRole('button', { name: 'Delete' }).click()
  await expect(builder).toContainText('Delete builder?')
  await builder.getByRole('button', { name: 'Delete' }).click()

  await expect(builder).toHaveCount(0)
  await expect
    .poll(() => asked(request))
    .toContainEqual({
      method: 'DELETE',
      path: `/${repository.scope}/actions/runners/${listed!.id}`,
      authorization: bearer,
    })
  expect((await listedOnGithub(request, repository.scope)).map((runner) => runner.name)).toEqual(['kept'])
})

test('replaces a runner taking one job after each job, until it is deleted', async ({ page, request }) => {
  test.setTimeout(120_000)
  const form = await openForm(page)
  await form.getByLabel('Repository or owner URL').fill(organization.url)
  await form.getByLabel('Name', { exact: true }).fill('pool-1')
  await form.getByRole('radio', { name: /One job/ }).check()
  await form.getByRole('checkbox', { name: /Replace it with a new runner/ }).check()
  await form.getByRole('button', { name: 'Create runner' }).click()

  const pool = row(page, owner.mine, 'pool-1')
  await expect(pool).toContainText('Replaced by a new runner after each job')
  const first = (await runnerNamed(request, 'pool-1'))!
  expect(first.replace).toBe(true)
  const firstToken = tokenOf(first)
  expect(docker('inspect', '--format', '{{index .Config.Labels "git-runner-swarm.replace"}}', containerOf(first)).trim()).toBe(
    'after-each-job',
  )

  // Its job takes three seconds; the panel looks every ten, with no one
  // asking it to. Another runner of the name then stands in its place.
  await expect
    .poll(async () => (await runnerNamed(request, 'pool-1'))?.id, { timeout: 45_000, intervals: [250] })
    .not.toBe(first.id)
  const second = (await runnerNamed(request, 'pool-1'))!
  const secondToken = tokenOf(second)
  // Ended here, while this one is at its job: nothing is left to replace.
  await request.delete(`${panel}/api/runners/${second.id}`)

  expect(second.replace).toBe(true)
  expect(secondToken).toMatch(/^FAKE-REGISTRATION-TOKEN-\d+$/)
  expect(secondToken).not.toBe(firstToken)
  // The finished one is removed once its replacement stands.
  await expect.poll(async () => (await runners(request)).filter((runner) => runner.name === 'pool-1')).toEqual([])
  expect(() => docker('inspect', containerOf(first))).toThrow()
  const tokens = (await asked(request)).filter(
    (request) => request.path === `/${organization.scope}/actions/runners/registration-token`,
  )
  expect(tokens).toHaveLength(2)

  // And none comes back.
  await page.waitForTimeout(12_000)
  expect(await runnerNamed(request, 'pool-1')).toBeUndefined()
  await expect(pool).toHaveCount(0)
})

test('leaves a runner taking one job as it finished, unless asked to replace it', async ({ page, request }) => {
  const runner = await create(request, { url: organization.url, name: 'one-shot', lifecycle: 'ephemeral' })
  await page.goto(panel)

  await expect(row(page, owner.mine, 'one-shot')).toContainText('Done with its job')
  await page.waitForTimeout(12_000)

  expect((await runnerNamed(request, 'one-shot'))?.id).toBe(runner.id)
  await expect(row(page, owner.mine, 'one-shot')).not.toContainText('Replaced')
})
