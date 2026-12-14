/**
 * Pulling a runner's image from the form. The panel every other test
 * drives runs an image built on this machine, which no registry has; so
 * these drive a second panel (`panel-pulls` in compose.yaml), whose image
 * is a small one a registry does have, and remove that image from Docker
 * first.
 */
import { expect, type Page, test } from '@playwright/test'

import { containerOf, deleteTestRunners, docker, owner, ownPanel, row, runnerNamed } from '../support'

/** The panel whose image can be pulled. Both panels manage the one Docker. */
const pullsPanel = 'http://127.0.0.1:18093'
/** The image that panel creates runners from: no other test's, so these may remove it. */
const image = 'bash:5.2'

test.skip(!ownPanel, 'drives the second panel the tests start, whose image a registry has')

/** Whether Docker has the image. */
function hasImage(): boolean {
  try {
    docker('image', 'inspect', '--format', '{{.Id}}', image)
    return true
  } catch {
    return false
  }
}

/** Removes the image from Docker, if Docker has it. No runner of the tests' is left using it. */
function removeImage(): void {
  if (hasImage()) docker('rmi', image)
}

async function openForm(page: Page) {
  await page.goto(`${pullsPanel}/`)
  await page.getByRole('banner').getByRole('button', { name: 'New runner' }).click()
  return page.getByRole('dialog', { name: 'New runner' })
}

/** The answer to the pull the form asks for next. */
function pullAsked(page: Page) {
  return page.waitForResponse(
    (response) => response.request().method() === 'POST' && response.url() === `${pullsPanel}/api/images/github-official/pull`,
  )
}

test.beforeAll(async ({ request }) => {
  await expect
    .poll(async () => (await request.get(`${pullsPanel}/api/health`).catch(() => null))?.ok() ?? false, {
      message: `the panel at ${pullsPanel} did not come up`,
      timeout: 60_000,
    })
    .toBe(true)
})

test.beforeEach(async ({ request }) => {
  await deleteTestRunners(request)
})

test.afterAll(async ({ request }) => {
  await deleteTestRunners(request)
  removeImage()
})

test('pulls an image Docker lacks before creating a runner, showing how far along the pull is', async ({
  page,
  request,
}) => {
  test.setTimeout(180_000)
  removeImage()

  const form = await openForm(page)
  await expect(form.getByText('which Docker does not have yet')).toBeVisible()
  await expect(form.getByRole('button', { name: 'Update image' })).toHaveCount(0)
  await form.getByLabel('Repository or owner URL').fill(`https://github.com/${owner.mine}/mindweaver`)
  await form.getByLabel('Registration token').fill('E2E-TOKEN')
  await form.getByLabel('Name', { exact: true }).fill('puller')
  const asked = pullAsked(page)
  await form.getByRole('button', { name: 'Create runner' }).click()

  // The pull is asked for on its own, and answered as it begins, not when it ends.
  const answer = await asked
  expect(answer.status()).toBe(202)
  expect(await answer.json()).toMatchObject({ image, present: false, pull: { status: 'pulling' } })
  await expect(form.getByRole('progressbar', { name: /^Pulling the image/ })).toBeVisible()
  await expect(form.getByRole('button', { name: 'Pulling the image…' })).toBeDisabled()

  // Pulled, the runner is created without being asked for again.
  await expect(page.getByRole('status').filter({ hasText: 'Created puller.' })).toBeVisible({ timeout: 120_000 })
  await expect(row(page, owner.mine, 'puller')).toBeVisible()
  expect(hasImage()).toBe(true)
  const runner = await runnerNamed(request, 'puller')
  expect(docker('inspect', '--format', '{{.Config.Image}}', containerOf(runner!)).trim()).toBe(image)

  // Docker has the image now, and the form says so.
  await page.getByRole('banner').getByRole('button', { name: 'New runner' }).click()
  await expect(page.getByRole('dialog', { name: 'New runner' }).getByText('which Docker has')).toBeVisible()
})

test('pulls an image Docker has again when asked to update it, and says when it is up to date', async ({ page }) => {
  test.setTimeout(180_000)
  if (!hasImage()) docker('pull', image)

  const form = await openForm(page)
  await expect(form.getByText('which Docker has')).toBeVisible()
  await expect(form.getByText('Runners already created keep the image they were created from')).toBeVisible()
  const asked = pullAsked(page)
  await form.getByRole('button', { name: 'Update image' }).click()

  const answer = await asked
  expect(answer.status()).toBe(202)
  expect(await answer.json()).toMatchObject({ image, present: true, pull: { status: 'pulling' } })
  await expect(form.getByRole('progressbar', { name: /^Pulling the image/ })).toBeVisible()

  // Said twice: where it is read, and where a screen reader is told.
  await expect(form.getByText('The image is up to date.').first()).toBeVisible({ timeout: 120_000 })
  await expect(form.getByRole('status')).toHaveText('The image is up to date.')
  await expect(form.getByRole('progressbar')).toHaveCount(0)
  await expect(form.getByRole('button', { name: 'Update image' })).toBeEnabled()
  expect(hasImage()).toBe(true)
})
