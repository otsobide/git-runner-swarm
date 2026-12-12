/**
 * What a runner is doing, as the panel tells it from what the runner
 * logs: the job it runs, said in its row, and asked about before the
 * runner is stopped or deleted. A runner of the stand-in image labelled
 * `on-a-job` runs a job for as long as it is up; labelled
 * `prints-its-log` as well, it buries the job's name under its
 * diagnostic log, as a runner created by an earlier panel does.
 */
import { expect, test } from '@playwright/test'

import {
  containerOf,
  createRunner,
  deleteTestRunners,
  docker,
  fileIn,
  onAJob,
  owner,
  printsItsLog,
  row,
  type Runner,
  runnerNamed,
  runningJob,
} from '../support'

let working: Runner
let waiting: Runner

test.beforeEach(async ({ page, request }) => {
  await deleteTestRunners(request)
  const url = `https://github.com/${owner.mine}/mindweaver`
  working = await createRunner(request, { url, name: 'deployer', labels: [onAJob] })
  waiting = await createRunner(request, { url, name: 'builder' })
  await page.goto('/')
})

function containerState(runner: Runner): string {
  return docker('inspect', '--format', '{{.State.Status}}', containerOf(runner)).trim()
}

test('says which job a runner is running, in its row and through the API', async ({ page, request }) => {
  const deployer = row(page, owner.mine, 'deployer')

  await expect(deployer.locator('.status')).toHaveText(`Running job ${runningJob}`)
  await expect(deployer.locator('.lamp')).toHaveClass(/lamp--up/)
  await expect(row(page, owner.mine, 'builder').locator('.status')).toHaveText('Running')
  await expect(page.locator('.counts')).toContainText('on a job')
  expect(await runnerNamed(request, 'deployer')).toMatchObject({ busy: true, job: runningJob })
  expect(await runnerNamed(request, 'builder')).toMatchObject({ busy: false, job: null })
})

test('starts a runner told to keep its diagnostic log out of what it writes', async ({ page }) => {
  // Once it says its job, it has written down what it was started with.
  await expect(row(page, owner.mine, 'deployer').locator('.status')).toHaveText(`Running job ${runningJob}`)

  expect(fileIn(working, 'run.env')).toContain('ACTIONS_RUNNER_PRINT_LOG_TO_STDOUT=0\n')
})

test('knows a runner that prints its diagnostic log is at a job, though not which, and asks before it stops it', async ({
  page,
  request,
}) => {
  const old = await createRunner(request, {
    url: `https://github.com/${owner.mine}/mindweaver`,
    name: 'old-timer',
    labels: [onAJob, printsItsLog],
  })
  await page.reload()
  const oldTimer = row(page, owner.mine, 'old-timer')

  await expect(oldTimer.locator('.status')).toHaveText('Running a job')
  expect(await runnerNamed(request, 'old-timer')).toMatchObject({ busy: true, job: null })

  await oldTimer.getByRole('button', { name: 'Stop', exact: true }).click()
  await expect(oldTimer).toContainText('Stop old-timer? It is running a job, which will be cancelled.')
  await oldTimer.getByRole('button', { name: 'Keep running' }).click()

  await expect(oldTimer.getByRole('button', { name: 'Logs' })).toBeVisible()
  expect(docker('inspect', '--format', '{{.State.Status}}', containerOf(old)).trim()).toBe('running')
})

test('asks before it stops a runner that is running a job, and stops it only when told to', async ({
  page,
  request,
}) => {
  const deployer = row(page, owner.mine, 'deployer')
  await expect(deployer.locator('.status')).toHaveText(`Running job ${runningJob}`)

  await deployer.getByRole('button', { name: 'Stop', exact: true }).click()
  await expect(deployer).toContainText(`Stop deployer? It is running job ${runningJob}, which will be cancelled.`)
  await deployer.getByRole('button', { name: 'Keep running' }).click()

  await expect(deployer.getByRole('button', { name: 'Logs' })).toBeVisible()
  await expect(deployer.locator('.status')).toHaveText(`Running job ${runningJob}`)
  expect(containerState(working)).toBe('running')

  await deployer.getByRole('button', { name: 'Stop', exact: true }).click()
  await deployer.getByRole('button', { name: 'Stop', exact: true }).click()

  await expect(deployer.locator('.status')).toHaveText('Stopped')
  expect(containerState(working)).toBe('exited')
  expect(await runnerNamed(request, 'deployer')).toMatchObject({ busy: false, job: null })
})

test('stops a runner that is running no job at once', async ({ page }) => {
  const builder = row(page, owner.mine, 'builder')
  // Long enough listed for the panel to have told a job, had it run one.
  await expect(row(page, owner.mine, 'deployer').locator('.status')).toHaveText(`Running job ${runningJob}`)

  await builder.getByRole('button', { name: 'Stop', exact: true }).click()

  await expect(builder.getByRole('button', { name: 'Keep running' })).toHaveCount(0)
  await expect(builder.locator('.status')).toHaveText('Stopped')
  expect(containerState(waiting)).toBe('exited')
  expect(containerState(working)).toBe('running')
})

test('says what deleting a runner does to the job it is running, before it deletes it', async ({ page }) => {
  const deployer = row(page, owner.mine, 'deployer')
  await expect(deployer.locator('.status')).toHaveText(`Running job ${runningJob}`)

  await deployer.getByRole('button', { name: 'Delete' }).click()
  await expect(deployer).toContainText(`Delete deployer? It is running job ${runningJob}, which will be cancelled.`)
  await deployer.getByRole('button', { name: 'Keep', exact: true }).click()

  await expect(deployer.getByRole('button', { name: 'Logs' })).toBeVisible()
  expect(containerState(working)).toBe('running')
})
