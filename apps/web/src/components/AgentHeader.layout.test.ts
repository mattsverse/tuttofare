// Lays out a sub-agent's header in Chromium with the app's real stylesheet: a model label squeezed to
// zero width cannot be seen in a string render. Needs `bunx playwright-core install chromium`.
import { afterAll, beforeAll, expect, test } from 'bun:test'
import { compile } from '@tailwindcss/node'
import { Scanner } from '@tailwindcss/oxide'
import path from 'node:path'
import { type Browser, chromium } from 'playwright-core'

const src = path.resolve(import.meta.dir, '..')
let browser: Browser
let css = ''
let script = ''

beforeAll(async () => {
  const compiler = await compile(await Bun.file(path.join(src, 'index.css')).text(), {
    base: src,
    onDependency: () => {},
  })
  css = compiler.build(new Scanner({ sources: [{ base: src, pattern: '**/*', negated: false }] }).scan())
  const bundle = await Bun.build({
    entrypoints: [path.join(import.meta.dir, 'AgentHeader.layout-fixture.tsx')],
    target: 'browser',
    define: { 'process.env.NODE_ENV': '"production"' },
  })
  const output = bundle.outputs[0]
  if (!bundle.success || !output) throw new Error(`could not bundle the fixture: ${bundle.logs.map((log) => log.message).join('\n')}`)
  script = await output.text()
  browser = await chromium.launch()
}, 60_000)

afterAll(async () => {
  await browser?.close()
})

async function measure(width: number, model: string, panel: boolean) {
  const page = await browser.newPage({ viewport: { width, height: 800 } })
  const root = `<div id="root" data-model="${model}" data-panel="${panel ? 'open' : 'closed'}"></div>`
  await page.setContent(`<!doctype html><html class="dark"><head><style>${css}</style></head><body>${root}</body></html>`)
  await page.addScriptTag({ content: script, type: 'module' })
  const label = page.locator('[data-agent-model]')
  await label.waitFor({ state: 'attached' })
  const box = await label.boundingBox()
  const text = await label.textContent()
  const nameBox = await page.locator('header h1').boundingBox()
  // The power and details buttons: nothing of the title may sit under them.
  const actionsBox = await page.locator('header > div:last-child').boundingBox()
  const overflow = await page.locator('header').evaluate((header) => header.scrollWidth - header.clientWidth)
  await page.close()
  return { box, text, nameBox, actionsBox, overflow }
}

// The header switches layout on its own width, which the sidebar (from 768px) and the docked
// details panel (from 1024px) also take from.
const widths = [320, 390, 640, 768, 1024, 1280]
const models = ['openai/gpt-5', 'google-gemini-cli/gemini-3.1-pro-preview']
for (const width of widths) {
  for (const model of models) {
    for (const panel of [false, true]) {
      test(`a sub-agent's model and name stay visible at ${width}px, ${model}, panel ${panel ? 'open' : 'closed'}`, async () => {
        const { box, text, nameBox, actionsBox, overflow } = await measure(width, model, panel)
        expect(text).toBe(model)
        expect(box?.width ?? 0).toBeGreaterThanOrEqual(48)
        expect(box?.height ?? 0).toBeGreaterThan(0)
        expect((box?.x ?? 0) + (box?.width ?? 0)).toBeLessThanOrEqual(width)
        expect(nameBox?.width ?? 0).toBeGreaterThanOrEqual(40)
        expect(overflow).toBe(0)
        expect((box?.x ?? 0) + (box?.width ?? 0)).toBeLessThanOrEqual(actionsBox?.x ?? 0)
      }, 30_000)
    }
  }
}
