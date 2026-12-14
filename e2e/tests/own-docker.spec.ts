/**
 * A runner given a Docker of its own: the engine the panel runs beside
 * it, what the two share, and both going together, volumes and all.
 *
 * The stand-in runner image has no Docker CLI, so what a job would do
 * with the engine is left to the backend's tests, which use GitHub's
 * image. Here it is the panel's part: the form, the row, and what Docker
 * then holds.
 */
import { expect, type Page, test } from '@playwright/test'

import { containerOf, deleteTestRunners, docker, fileIn, owner, rack, row, runnerNamed, runners, type Runner } from '../support'

/** The image the panel runs the engines from, unless told otherwise. */
const engineImage = 'docker:29-dind'

/** An engine takes longer to start, and to stop, than a runner that only pretends. */
test.describe.configure({ timeout: 180_000 })

test.beforeAll(() => {
  // Pulled here if Docker lacks it, so that no test waits on the panel pulling it.
  test.setTimeout(600_000)
  try {
    docker('image', 'inspect', '--format', '{{.Id}}', engineImage)
  } catch {
    docker('pull', '--quiet', engineImage)
  }
})

test.beforeEach(async ({ request }) => {
  await deleteTestRunners(request)
})

function engineOf(runner: Runner): string {
  return `${containerOf(runner)}-docker`
}

function inspect(container: string, format: string): string {
  return docker('inspect', '--format', format, container).trim()
}

/** The volumes labelled as parts of the engine of a runner's own. */
function volumesOf(runner: Runner): string[] {
  return docker('volume', 'ls', '--quiet', '--filter', `label=git-runner-swarm.engine-of=${runner.id}`)
    .split('\n')
    .filter((volume) => volume !== '')
    .sort()
}

function succeeds(...args: string[]): boolean {
  try {
    docker(...args)
    return true
  } catch {
    return false
  }
}

async function openForm(page: Page) {
  await page.goto('/')
  await page.getByRole('banner').getByRole('button', { name: 'New runner' }).click()
  return page.getByRole('dialog', { name: 'New runner' })
}

test('gives a runner a Docker of its own, beside it, when the form asks for one', async ({ page, request }) => {
  const form = await openForm(page)
  await form.getByLabel('Repository or owner URL').fill(`https://github.com/${owner.mine}/mindweaver`)
  await form.getByLabel('Registration token').fill('E2E-TOKEN')
  await form.getByLabel('Name', { exact: true }).fill('container-jobs')
  await expect(form.getByRole('radio', { name: /No Docker/ })).toBeChecked()
  await form.getByRole('radio', { name: /A Docker of its own/ }).check()
  await form.getByRole('button', { name: 'Create runner' }).click()

  const shown = row(page, owner.mine, 'container-jobs')
  await expect(shown).toContainText('Its jobs use a Docker of its own', { timeout: 120_000 })
  await expect(shown).toContainText('Running')
  const runner = (await runnerNamed(request, 'container-jobs'))!
  const engine = engineOf(runner)

  // Its engine: a privileged container that is the runner's, and no runner.
  expect(inspect(engine, '{{.Config.Image}} {{.HostConfig.Privileged}} {{.State.Status}}')).toBe(
    `${engineImage} true running`,
  )
  expect(inspect(engine, '{{index .Config.Labels "git-runner-swarm.engine-of"}}')).toBe(runner.id)
  expect(inspect(engine, '{{index .Config.Labels "git-runner-swarm.managed"}}')).toBe('')
  expect((await runners(request)).filter((listed) => listed.owner === owner.mine)).toHaveLength(1)
  await expect(rack(page, owner.mine).locator('li.row')).toHaveCount(1)

  // The runner is in its engine's network, with no privilege of its own, and waits for the engine.
  expect(inspect(containerOf(runner), '{{.HostConfig.NetworkMode}} {{.HostConfig.Privileged}}')).toBe(
    `container:${inspect(engine, '{{.Id}}')} false`,
  )
  await expect
    .poll(() => (succeeds('exec', containerOf(runner), 'test', '-f', '/home/runner/run.env') ? fileIn(runner, 'run.env') : ''))
    .toContain('RUNNER_WAIT_FOR_DOCKER_IN_SECONDS=120')

  // They share the socket's directory and the work directory, at the same paths.
  const mounts = '{{range .Mounts}}{{.Destination}}={{.Name}} {{end}}'
  const shared = [
    `/home/runner/_work=${containerOf(runner)}-home-runner-_work`,
    `/var/run=${containerOf(runner)}-var-run`,
  ]
  expect(inspect(containerOf(runner), mounts).split(' ').sort()).toEqual(shared)
  expect(inspect(engine, mounts).split(' ').sort()).toEqual(expect.arrayContaining(shared))
  expect(volumesOf(runner)).toEqual([
    `${containerOf(runner)}-home-runner-_work`,
    `${containerOf(runner)}-home-runner-externals`,
    `${containerOf(runner)}-var-run`,
  ])

  // The runner's own user may write where it works, and use the engine's socket once the engine listens.
  await expect.poll(() => succeeds('exec', engine, 'docker', 'info'), { timeout: 120_000 }).toBe(true)
  expect(
    docker('exec', containerOf(runner), 'sh', '-c', 'id -u; test -w /var/run/docker.sock && echo may use it').split('\n'),
  ).toEqual(['1001', 'may use it', ''])
  docker('exec', containerOf(runner), 'sh', '-c', 'echo from the runner > /home/runner/_work/file')
  expect(docker('exec', engine, 'cat', '/home/runner/_work/file')).toBe('from the runner\n')
})

test('stops, starts and deletes a runner together with its Docker', async ({ page, request }) => {
  const created = await request.post('/api/runners', {
    data: {
      url: `https://github.com/${owner.mine}/mindweaver`,
      name: 'paired',
      token: 'E2E-TOKEN',
      docker: 'own',
    },
  })
  expect(created.status()).toBe(201)
  const runner = (await created.json()) as Runner
  const engine = engineOf(runner)
  const states = () => [containerOf(runner), engine].map((container) => inspect(container, '{{.State.Status}}'))
  await page.goto('/')
  const paired = row(page, owner.mine, 'paired')
  expect(states()).toEqual(['running', 'running'])

  await paired.getByRole('button', { name: 'Stop' }).click()

  await expect(paired).toContainText('Stopped', { timeout: 60_000 })
  await expect(paired.getByRole('button', { name: 'Start' })).toBeVisible({ timeout: 60_000 })
  expect(states()).toEqual(['exited', 'exited'])

  await paired.getByRole('button', { name: 'Start' }).click()

  await expect(paired).toContainText('Running', { timeout: 60_000 })
  expect(states()).toEqual(['running', 'running'])
  expect(volumesOf(runner)).toHaveLength(3)

  await paired.getByRole('button', { name: 'Delete' }).click()
  await paired.getByRole('button', { name: 'Delete' }).click()

  await expect(paired).toHaveCount(0, { timeout: 60_000 })
  expect(succeeds('inspect', containerOf(runner))).toBe(false)
  expect(succeeds('inspect', engine)).toBe(false)
  expect(volumesOf(runner)).toEqual([])
})
