/**
 * What runners do on their own, shown as the panel polls: a runner that
 * cannot register, stopped where it would be retried for ever, and an
 * ephemeral runner done with its job. The stand-in image refuses the
 * token `expired`, as GitHub refuses one, and takes an ephemeral runner's
 * job in three seconds.
 */
import { expect, test } from '@playwright/test'

import { containerOf, createRunner, deleteTestRunners, docker, owner, row, runnerNamed } from '../support'

test.beforeEach(async ({ request }) => {
  await deleteTestRunners(request)
})

test('shows an ephemeral runner that cannot register as one that could not', async ({ page, request }) => {
  await createRunner(request, {
    url: `https://github.com/${owner.mine}/mindweaver`,
    name: 'expired',
    token: 'expired',
    lifecycle: 'ephemeral',
  })
  await page.goto('/')
  const expired = row(page, owner.mine, 'expired')

  await expect(expired).toContainText('Could not register')
  await expect(expired).toContainText('Its logs say why')
  await expect(expired.locator('.lamp')).toHaveClass(/lamp--down/)
  await expect(page.locator('.counts')).toContainText('failed')
})

test('stops a persistent runner that cannot register, rather than have it restarted for ever', async ({
  page,
  request,
}) => {
  await createRunner(request, {
    url: `https://github.com/${owner.mine}/mindweaver`,
    name: 'refused-again',
    token: 'expired',
  })
  await page.goto('/')
  const refused = row(page, owner.mine, 'refused-again')

  await expect(refused).toContainText('Could not register', { timeout: 45_000 })
  await expect(refused.locator('.lamp')).toHaveClass(/lamp--down/)
  await expect(refused.getByRole('button', { name: 'Start' })).toBeVisible()

  // Its container is stopped, as a runner stopped by hand: Docker does
  // not start it again, whatever its restart policy.
  const runner = (await runnerNamed(request, 'refused-again'))!
  expect(runner.status).toBe('exited')
  expect(runner.exit_code).toBe(78)
  expect(runner.registration_failed).toBe(true)
  await page.waitForTimeout(3_000)
  expect(docker('inspect', '--format', '{{.State.Status}}', containerOf(runner)).trim()).toBe('exited')

  await refused.getByRole('button', { name: 'Logs' }).click()
  const log = page.getByRole('dialog', { name: 'Logs of refused-again' }).getByLabel('Log of refused-again')
  await expect(log).toContainText('could not register, and is stopped rather than restarted')
})

test('shows an ephemeral runner done with its job', async ({ page, request }) => {
  await createRunner(request, {
    url: `https://github.com/${owner.mine}`,
    name: 'one-shot',
    lifecycle: 'ephemeral',
  })
  await page.goto('/')
  const oneShot = row(page, owner.mine, 'one-shot')

  await expect(oneShot).toContainText('Running')
  await expect(oneShot).toContainText('Done with its job')
  await expect(oneShot.locator('.lamp')).toHaveClass(/lamp--idle/)
})
