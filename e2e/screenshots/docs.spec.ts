/**
 * The screenshots the documentation shows, taken in dark mode, into
 * docs/images. Run with `npm run screenshots`, then look them over before
 * committing them.
 */
import { join } from 'node:path'

import { expect, type Page, test } from '@playwright/test'

import { here } from '../support'
import { sampleForges, sampleImages, sampleLog, sampleRunners } from './sample'

const folder = join(here, '..', 'docs', 'images')

/** Answers the panel's API with the sample runners, as a panel would. */
async function showSamples(page: Page): Promise<void> {
  await page.route(
    (url) => url.pathname === '/api/runners',
    (route) => route.fulfill({ json: sampleRunners }),
  )
  await page.route(
    (url) => url.pathname === '/api/images',
    (route) => route.fulfill({ json: sampleImages }),
  )
  await page.route(
    (url) => /^\/api\/runners\/[^/]+\/logs$/.test(url.pathname),
    (route) => route.fulfill({ json: { lines: sampleLog } }),
  )
  // A panel that asks for no password, so the panel is what loads.
  await page.route(
    (url) => url.pathname === '/api/session',
    (route) => route.fulfill({ json: { login: false, authenticated: true } }),
  )
  await page.route(
    (url) => url.pathname === '/api/forges',
    (route) => route.fulfill({ json: sampleForges }),
  )
  // A log followed is a stream that never ends, which no route can
  // answer: a stand-in for the browser's EventSource gives the sample, and
  // stays open.
  await page.addInitScript((lines) => {
    class SampleEvents extends EventTarget {
      readyState = 0
      constructor() {
        super()
        setTimeout(() => {
          this.readyState = 1
          this.dispatchEvent(new MessageEvent('ready', { data: '{}' }))
          lines.forEach((line, index) =>
            this.dispatchEvent(new MessageEvent('line', { data: JSON.stringify(line), lastEventId: String(index) })),
          )
        })
      }
      close() {
        this.readyState = 2
      }
    }
    Object.assign(window, { EventSource: SampleEvents })
  }, sampleLog)
}

async function openPanel(page: Page): Promise<void> {
  await showSamples(page)
  await page.goto('/')
  await expect(page.getByRole('heading', { name: 'quayside-dev' })).toBeVisible()
  await page.evaluate(() => document.fonts.ready)
}

test.describe('on a desktop', () => {
  test.use({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 2 })

  test('the runners', async ({ page }) => {
    await openPanel(page)
    await page.screenshot({ path: join(folder, 'runners.png'), fullPage: true, animations: 'disabled' })
  })

  test('creating a runner', async ({ page }) => {
    // Tall enough for the whole form, down to its buttons.
    await page.setViewportSize({ width: 1280, height: 1400 })
    await openPanel(page)
    await page.getByRole('button', { name: 'New runner' }).click()
    const dialog = page.getByRole('dialog', { name: 'New runner' })
    await dialog.getByLabel('Repository or owner URL').fill('https://github.com/lumen-labs/inference')
    await dialog.getByLabel('Registration token').fill('SAMPLE-REGISTRATION-TOKEN')
    await dialog.getByLabel('Name', { exact: true }).fill('gpu-2')
    await dialog.getByLabel('Labels').fill('gpu, cuda')
    const gpus = dialog.getByRole('checkbox', { name: /this host’s GPUs/ })
    await gpus.check()
    await gpus.blur()
    await page.screenshot({ path: join(folder, 'new-runner.png'), animations: 'disabled' })
  })

  test('a runner’s logs', async ({ page }) => {
    await openPanel(page)
    const gpu = page.locator('li.row', { has: page.getByRole('heading', { level: 3, name: 'gpu-1' }) })
    await gpu.getByRole('button', { name: 'Logs' }).click()
    await expect(page.getByRole('dialog', { name: 'Logs of gpu-1' }).getByText('Job evaluate completed')).toBeVisible()
    await page.screenshot({ path: join(folder, 'runner-logs.png'), animations: 'disabled' })
  })
})

test.describe('on a phone', () => {
  test.use({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true })

  test('the runners', async ({ page }) => {
    await openPanel(page)
    await page.screenshot({ path: join(folder, 'runners-phone.png'), animations: 'disabled' })
  })
})
