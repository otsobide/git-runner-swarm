/**
 * A runner's logs, read from its row: what the runner's container wrote,
 * each line as it is written, with its time, and the whole log to
 * download.
 */
import { readFile } from 'node:fs/promises'

import { expect, test } from '@playwright/test'

import { containerOf, createRunner, deleteTestRunners, docker, owner, panelUrl, row } from '../support'

test.beforeEach(async ({ request }) => {
  await deleteTestRunners(request)
})

test('shows what a runner logged, and keeps showing what it logs next', async ({ page, request }) => {
  const runner = await createRunner(request, { url: `https://github.com/${owner.mine}/mindweaver`, name: 'talker' })
  await page.goto('/')

  await row(page, owner.mine, 'talker').getByRole('button', { name: 'Logs' }).click()
  const logs = page.getByRole('dialog', { name: 'Logs of talker' })
  const log = logs.getByLabel('Log of talker')
  await expect(log).toContainText('Runner successfully added')
  await expect(log).toContainText('Listening for Jobs')

  await request.post(`${panelUrl}/api/runners/${runner.id}/stop`)
  await expect(log).toContainText('Runner stopped')
  await expect(logs.getByRole('status')).toHaveText(/The runner has stopped/)

  // Started again, it goes on with the new run's lines, repeating none.
  await request.post(`${panelUrl}/api/runners/${runner.id}/start`)
  const lines = (text: string) => log.locator('.line', { hasText: text })
  await expect(lines('Listening for Jobs')).toHaveCount(2)
  await expect(lines('Runner successfully added')).toHaveCount(1)
  await expect(lines('Runner stopped')).toHaveCount(1)
  await expect(logs.getByRole('status')).toHaveText('Live: lines appear as the runner writes them.')

  await page.keyboard.press('Escape')
  await expect(logs).toBeHidden()
  await expect(row(page, owner.mine, 'talker').getByRole('button', { name: 'Logs' })).toBeFocused()
})

test('shows each line the moment the runner writes it, with when it wrote it', async ({ page, request }) => {
  const runner = await createRunner(request, { url: `https://github.com/${owner.mine}/mindweaver`, name: 'live' })
  await page.goto('/')
  await row(page, owner.mine, 'live').getByRole('button', { name: 'Logs' }).click()
  const logs = page.getByRole('dialog', { name: 'Logs of live' })
  const log = logs.getByLabel('Log of live')
  await expect(log).toContainText('Listening for Jobs')
  await expect(logs.getByRole('status')).toHaveText('Live: lines appear as the runner writes them.')

  for (const number of [1, 2, 3]) {
    // Written to the container's output, as the runner writes its own.
    docker('exec', containerOf(runner), 'sh', '-c', `echo "Live line ${number}" > /proc/1/fd/1`)
    // Read again every three seconds, as the log was, it would show a
    // second later or more, two times out of three.
    await expect(log).toContainText(`Live line ${number}`, { timeout: 1_000 })
  }

  const line = log.locator('.line', { hasText: 'Live line 3' })
  await expect(line.locator('time')).toHaveText(/^\d\d:\d\d:\d\d\s*$/)
  await expect(line.locator('time')).toHaveAttribute('datetime', /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/)
  await logs.getByLabel('Show times').uncheck()
  await expect(line.locator('time')).toHaveCount(0)
  await expect(line).toHaveText('Live line 3')
})

test('downloads a runner’s whole log, each line after when it was written', async ({ page, request }) => {
  await createRunner(request, { url: `https://github.com/${owner.mine}/mindweaver`, name: 'kept' })
  await page.goto('/')
  await row(page, owner.mine, 'kept').getByRole('button', { name: 'Logs' }).click()
  const logs = page.getByRole('dialog', { name: 'Logs of kept' })
  await expect(logs.getByLabel('Log of kept')).toContainText('Listening for Jobs')

  const downloading = page.waitForEvent('download')
  await logs.getByRole('link', { name: 'Download' }).click()
  const download = await downloading

  expect(download.suggestedFilename()).toBe('kept.log')
  const text = await readFile(await download.path(), 'utf8')
  const time = String.raw`\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{9}Z`
  expect(text).toMatch(new RegExp(`^${time} Runner successfully added$`, 'm'))
  expect(text).toMatch(new RegExp(`^${time} Listening for Jobs$`, 'm'))
})

test('shows why a runner failed, in what it wrote to its error output', async ({ page, request }) => {
  await createRunner(request, {
    url: `https://github.com/${owner.mine}/mindweaver`,
    name: 'refused',
    token: 'expired',
    lifecycle: 'ephemeral',
  })
  await page.goto('/')
  await expect(row(page, owner.mine, 'refused')).toContainText('Could not register')

  await row(page, owner.mine, 'refused').getByRole('button', { name: 'Logs' }).click()

  const log = page.getByRole('dialog', { name: 'Logs of refused' }).getByLabel('Log of refused')
  const errors = log.locator('.line--stderr')
  await expect(errors.first()).toContainText('Http response code: NotFound')
  await expect(errors.nth(1)).toContainText('The runner could not register')
})
