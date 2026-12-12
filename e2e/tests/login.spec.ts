/**
 * A panel given a password: its API is answered to nobody who has not
 * logged in, the login form stands where the panel would, and a script
 * is let in by the password alone.
 *
 * These tests use the second panel, `panel-locked` in compose.yaml, which
 * keeps its runners in memory: nothing here reaches Docker.
 */
import { execFileSync } from 'node:child_process'
import { join } from 'node:path'

import { type APIRequestContext, expect, type Page, test } from '@playwright/test'

import { docker, here, lockedPanel, owner, ownPanel, row, type Runner, waitForPanel } from '../support'

test.skip(!ownPanel, 'needs the panel that asks for a password, which only the tests start')

const api = `${lockedPanel.url}/api`
/** What a script sends to be let in. */
const asScript = { Authorization: `Bearer ${lockedPanel.password}` }
const compose = (...args: string[]) =>
  execFileSync('docker', ['compose', '--file', join(here, 'compose.yaml'), ...args], { encoding: 'utf8' })

const loginForm = (page: Page) => page.getByRole('heading', { level: 2, name: 'Log in' })

async function logIn(page: Page, password: string = lockedPanel.password) {
  await page.getByLabel('Password').fill(password)
  await page.getByRole('button', { name: 'Log in' }).click()
}

/** Deletes the runners these tests created on the panel, and no other. */
async function deleteTestRunners(request: APIRequestContext) {
  const runners = (await (await request.get(`${api}/runners`, { headers: asScript })).json()) as Runner[]
  for (const runner of runners) {
    if (runner.owner.startsWith('e2e-')) await request.delete(`${api}/runners/${runner.id}`, { headers: asScript })
  }
}

test.beforeEach(async ({ request }) => {
  await deleteTestRunners(request)
})

test.afterAll(async ({ request }) => {
  await deleteTestRunners(request)
})

test('shows the login form where the panel would be, and refuses its API, to who has not logged in', async ({
  page,
  request,
}) => {
  await page.goto(lockedPanel.url)

  await expect(loginForm(page)).toBeVisible()
  await expect(page.getByLabel('Password')).toBeFocused()
  await expect(page.getByRole('button', { name: 'New runner' })).toHaveCount(0)
  await expect(page.getByRole('alert')).toHaveCount(0)

  const refused = await request.get(`${api}/runners`)
  expect(refused.status()).toBe(401)
  expect(await refused.json()).toEqual({
    error: 'this panel asks for its password: log in, or send it as `Authorization: Bearer`',
  })
  const created = await request.post(`${api}/runners`, {
    data: { url: `https://github.com/${owner.mine}/mindweaver`, name: 'uninvited', token: 'E2E-TOKEN' },
  })
  expect(created.status()).toBe(401)
  expect((await request.get(`${api}/images`)).status()).toBe(401)
  expect((await request.get(`${api}/nothing-here`)).status()).toBe(401)
  expect(await (await request.get(`${api}/session`)).json()).toEqual({ login: true, authenticated: false })
  expect((await request.get(`${api}/runners`, { headers: asScript })).ok()).toBe(true)
  expect(await (await request.get(`${api}/runners`, { headers: asScript })).json()).toEqual([])
})

test('says a wrong password is wrong, and lets nobody in', async ({ page }) => {
  await page.goto(lockedPanel.url)

  await logIn(page, 'e2e-correct-horsf')

  await expect(page.getByRole('alert')).toHaveText('That is not the panel\'s password.')
  await expect(page.getByLabel('Password')).toHaveAttribute('aria-invalid', 'true')
  await expect(page.getByLabel('Password')).toBeFocused()
  await expect(loginForm(page)).toBeVisible()
  expect(await page.context().cookies(lockedPanel.url)).toEqual([])
})

test('logs in, creates a runner, and logs out', async ({ page }) => {
  await page.goto(lockedPanel.url)
  await logIn(page)

  await expect(page.getByRole('heading', { name: 'No runners yet' })).toBeVisible()
  await expect(loginForm(page)).toHaveCount(0)
  // The session is a cookie no script of any page can read, nor any other site have sent.
  expect(await page.context().cookies(lockedPanel.url)).toEqual([
    expect.objectContaining({
      name: 'grs_session_18091',
      value: expect.stringMatching(/^[0-9a-f]{64}$/),
      path: '/',
      httpOnly: true,
      sameSite: 'Strict',
    }),
  ])
  expect(await page.evaluate(() => document.cookie)).toBe('')

  await page.getByRole('banner').getByRole('button', { name: 'New runner' }).click()
  const form = page.getByRole('dialog', { name: 'New runner' })
  await form.getByLabel('Repository or owner URL').fill(`https://github.com/${owner.mine}/mindweaver`)
  await form.getByLabel('Registration token').fill('E2E-TOKEN')
  await form.getByLabel('Name', { exact: true }).fill('behind-the-door')
  await form.getByRole('button', { name: 'Create runner' }).click()
  await expect(page.getByRole('status')).toContainText('Created behind-the-door.')
  await expect(row(page, owner.mine, 'behind-the-door')).toContainText('Running')

  // Still logged in after a reload: the browser kept the cookie.
  await page.reload()
  await expect(row(page, owner.mine, 'behind-the-door')).toContainText('Running')

  await page.getByRole('button', { name: 'Log out' }).click()
  await expect(loginForm(page)).toBeVisible()
  await expect(page.getByLabel('Password')).toBeFocused()
  await expect(row(page, owner.mine, 'behind-the-door')).toHaveCount(0)
  expect(await page.context().cookies(lockedPanel.url)).toEqual([])
  expect((await page.request.get(`${api}/runners`)).status()).toBe(401)
  await page.reload()
  await expect(loginForm(page)).toBeVisible()
})

test('lets a script in by the password as a bearer token, and by no other', async ({ request }) => {
  const created = await request.post(`${api}/runners`, {
    headers: asScript,
    data: { url: `https://github.com/${owner.mine}/mindweaver`, name: 'scripted', token: 'E2E-TOKEN' },
  })
  const listed = await request.get(`${api}/runners?owner=${owner.mine}`, { headers: asScript })
  const session = await request.get(`${api}/session`, { headers: asScript })
  const wrong = await request.get(`${api}/runners`, { headers: { Authorization: 'Bearer e2e-correct-horsf' } })

  expect(created.status()).toBe(201)
  expect(((await listed.json()) as Runner[]).map((runner) => runner.name)).toEqual(['scripted'])
  // A script is given no cookie to keep: it sends the password each time.
  expect(listed.headers()['set-cookie']).toBeUndefined()
  expect(await session.json()).toEqual({ login: true, authenticated: true })
  expect(wrong.status()).toBe(401)
  expect(await wrong.json()).toEqual({ error: 'that is not the panel\'s password' })
  expect(wrong.headers()['www-authenticate']).toBe('Bearer')
})

test('is checked healthy by its container with no password to give', async ({ request }) => {
  expect((await request.get(`${api}/health`)).status()).toBe(200)

  const container = compose('ps', '--quiet', 'panel-locked').trim()
  // The image's check runs every thirty seconds.
  await expect
    .poll(() => docker('inspect', '--format', '{{.State.Health.Status}}', container).trim(), { timeout: 50_000 })
    .toBe('healthy')
})

test('asks for the password again, without a reload, once the panel was restarted', async ({ page }) => {
  await page.goto(lockedPanel.url)
  await logIn(page)
  await expect(page.getByRole('heading', { name: 'No runners yet' })).toBeVisible()

  // Sessions are kept in memory: a panel restarted knows none of them.
  compose('restart', 'panel-locked')
  await waitForPanel(undefined, lockedPanel.url)

  await expect(loginForm(page)).toBeVisible()
  await expect(page.getByRole('status')).toHaveText('Your session ended. Log in again to carry on.')
  await expect(page.getByRole('alert')).toHaveCount(0)

  await logIn(page)
  await expect(page.getByRole('heading', { name: 'No runners yet' })).toBeVisible()
})
