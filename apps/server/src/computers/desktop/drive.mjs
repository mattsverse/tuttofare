// tuttofare-drive: the agent's hands on its computer's screen. Tuttofare runs it through the
// provider's exec, one action per call, as `tuttofare-drive '<json>'`, and reads one JSON answer
// from stdout: {"ok": true, "text": "...", "image"?: {...}} or {"ok": false, "error": "..."}.
//
// Desktop actions (screenshots, clicks and keys anywhere on the screen) run here with ffmpeg and
// xdotool. Browser actions go to a daemon this script starts on first use: it keeps a visible
// Chromium on the desktop, so a person watching sees what the agent does and can take over the
// same window, and it keeps the element refs of the last snapshot between calls.
import { AsyncLocalStorage } from 'node:async_hooks'
import { execFile, spawn } from 'node:child_process'
import { mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createServer, request } from 'node:http'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

const SOCKET = '/tmp/tuttofare-drive.sock'
/** Holds the daemon's process id, so only one daemon (and one Chromium) runs at a time. */
const PIDFILE = '/tmp/tuttofare-drive.pid'
const PROFILE = '/root/.config/tuttofare-browser'
const CHROMIUM = process.env.TUTTOFARE_CHROMIUM ?? '/usr/bin/chromium'
/** Screenshots are at most this wide; coordinates the agent gives are in screenshot pixels. */
const MAX_WIDTH = 1280
/** The most of a snapshot returned at once, in characters; `from` reads on. */
const SNAPSHOT_LIMIT = 24_000
const ACTION_TIMEOUT = 15_000
const run = promisify(execFile)

class Refusal extends Error {}

const refuse = (message) => {
  throw new Refusal(message)
}

function number(value, name) {
  if (typeof value !== 'number' || !Number.isFinite(value)) refuse(`Give ${name} as a number.`)
  return value
}

function text(value, name) {
  if (typeof value !== 'string' || value === '') refuse(`Give ${name}.`)
  return value
}

// --- The desktop ---------------------------------------------------------------------------

async function screenSize() {
  const { stdout } = await run('xdotool', ['getdisplaygeometry'])
  const [width, height] = stdout.trim().split(/\s+/).map(Number)
  return { width, height }
}

/** How many screen pixels one screenshot pixel covers. */
const scaleOf = (width) => (width > MAX_WIDTH ? width / MAX_WIDTH : 1)

/** Runs `command` and returns its standard output; `input`, if given, goes to its standard input. */
function capture(command, args, input) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: [input ? 'pipe' : 'ignore', 'pipe', 'pipe'] })
    if (input) child.stdin.end(input)
    const out = []
    let err = ''
    child.stdout.on('data', (chunk) => out.push(chunk))
    child.stderr.on('data', (chunk) => (err += chunk))
    child.on('error', reject)
    child.on('close', (code) =>
      code === 0 ? resolve(Buffer.concat(out)) : reject(new Error(err.trim() || `${command} failed`)),
    )
  })
}

/** The width and height a JPEG says it has, from its start-of-frame marker. */
function jpegSize(jpeg) {
  let at = 2
  while (at + 9 < jpeg.length) {
    if (jpeg[at] !== 0xff) break
    const marker = jpeg[at + 1]
    const length = jpeg.readUInt16BE(at + 2)
    // SOF0 to SOF15, without DHT (C4), JPG (C8) and DAC (CC).
    if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker)) {
      return { height: jpeg.readUInt16BE(at + 5), width: jpeg.readUInt16BE(at + 7) }
    }
    at += 2 + length
  }
  return { width: 0, height: 0 }
}

async function desktopScreenshot() {
  const { width, height } = await screenSize()
  const scale = scaleOf(width)
  const w = Math.round(width / scale)
  const h = Math.round(height / scale)
  const jpeg = await capture('ffmpeg', [
    '-loglevel', 'error', '-f', 'x11grab', '-video_size', `${width}x${height}`,
    '-i', process.env.DISPLAY ?? ':0', '-frames:v', '1', '-vf', `scale=${w}:${h}`,
    '-q:v', '5', '-f', 'image2pipe', '-vcodec', 'mjpeg', '-',
  ])
  const note = scale > 1 ? ` The screen is ${width}×${height}; give coordinates in this screenshot's pixels.` : ''
  return {
    text: `The whole screen, ${w}×${h} pixels.${note}`,
    image: { data: jpeg.toString('base64'), mime: 'image/jpeg', width: w, height: h },
  }
}

/** Screen pixels for a point in screenshot pixels. */
async function point(x, y) {
  const { width, height } = await screenSize()
  const scale = scaleOf(width)
  const px = Math.round(number(x, 'x') * scale)
  const py = Math.round(number(y, 'y') * scale)
  if (px < 0 || py < 0 || px >= width || py >= height) refuse('That point is off the screen.')
  return [String(px), String(py)]
}

const BUTTONS = { left: '1', middle: '2', right: '3' }

const desktop = {
  async desktop_screenshot() {
    return desktopScreenshot()
  },
  async desktop_click({ x, y, button = 'left', double = false }) {
    const which = BUTTONS[button] ?? refuse('The button is left, middle or right.')
    const [px, py] = await point(x, y)
    // No --sync on moves: it waits for the pointer to move, forever when it is there already.
    await run('xdotool', ['mousemove', px, py, 'click', '--repeat', double ? '2' : '1', which])
    return { text: `Clicked ${button}${double ? ' twice' : ''} at (${x}, ${y}).` }
  },
  async desktop_type({ text: typed }) {
    await run('xdotool', ['type', '--delay', '8', '--', text(typed, 'the text to type')])
    return { text: `Typed ${typed.length} characters.` }
  },
  async desktop_key({ keys }) {
    const combos = text(keys, 'the keys, such as ctrl+l or Return').trim().split(/\s+/)
    await run('xdotool', ['key', '--clearmodifiers', '--', ...combos])
    return { text: `Pressed ${combos.join(' ')}.` }
  },
  async desktop_scroll({ x, y, direction = 'down', amount = 3 }) {
    const wheel = { up: '4', down: '5', left: '6', right: '7' }[direction] ?? refuse('The direction is up, down, left or right.')
    const clicks = Math.min(Math.max(Math.round(number(amount, 'amount')), 1), 30)
    const [px, py] = await point(x, y)
    await run('xdotool', ['mousemove', px, py, 'click', '--repeat', String(clicks), wheel])
    return { text: `Scrolled ${direction} ${clicks} times at (${x}, ${y}).` }
  },
  async desktop_drag({ from_x, from_y, to_x, to_y }) {
    const [x1, y1] = await point(from_x, from_y)
    const [x2, y2] = await point(to_x, to_y)
    // Press, nudge so the drag starts, travel, nudge again at the target so it registers a drop
    // spot, then let go: one jump from press to release is no drag to most programs. Nudges go
    // toward the middle of the screen, so they never push against an edge.
    const { width, height } = await screenSize()
    const toward = (at, size, step) => String(Number(at) < size / 2 ? step : -step)
    const nudge = (x, y, step) => [toward(x, width, step), toward(y, height, step)]
    const [ax, ay] = nudge(x1, y1, 10)
    const [bx, by] = nudge(x2, y2, 5)
    const back = (value) => String(-Number(value))
    try {
      await run('xdotool', [
        'mousemove', x1, y1, 'sleep', '0.1', 'mousedown', '1', 'sleep', '0.2',
        'mousemove_relative', '--', ax, ay, 'sleep', '0.2',
        'mousemove_relative', '--', ax, ay, 'sleep', '0.2',
        'mousemove', x2, y2, 'sleep', '0.3',
        'mousemove_relative', '--', bx, by, 'sleep', '0.3',
        'mousemove_relative', '--', back(bx), back(by), 'sleep', '0.3',
      ])
    } finally {
      // Whatever happened, the button must not stay held down.
      await run('xdotool', ['mouseup', '1']).catch(() => {})
    }
    return { text: `Dragged from (${from_x}, ${from_y}) to (${to_x}, ${to_y}).` }
  },
}

// --- The browser (in the daemon) -----------------------------------------------------------

let context = null
let page = null
/** The last snapshot of each page, to tell the agent what changed. */
const seen = new WeakMap()
/** The tab the agent last saw a snapshot of: its refs are the ones the agent knows. */
let refsFrom = null

async function browser() {
  if (context) return context
  const { chromium } = await import('playwright-core')
  mkdirSync(PROFILE, { recursive: true })
  // A lock left by a box that went to sleep would stop Chromium from starting.
  for (const file of ['SingletonLock', 'SingletonSocket', 'SingletonCookie']) rmSync(`${PROFILE}/${file}`, { force: true })
  context = await chromium.launchPersistentContext(PROFILE, {
    headless: false,
    executablePath: CHROMIUM,
    viewport: null,
    // Sleep stops the box and Chromium with it: no "restore pages" bubble over the page after.
    args: [
      '--no-sandbox', '--test-type', '--start-maximized', '--no-first-run', '--no-default-browser-check',
      '--password-store=basic', '--hide-crash-restore-bubble',
    ],
  })
  // The person closed the window: the next action opens it again.
  context.on('close', () => {
    context = null
    page = null
  })
  context.on('page', (opened) => {
    page = opened
    watchDialogs(opened)
  })
  for (const each of context.pages()) watchDialogs(each)
  return context
}

/**
 * The title of the tab Chromium shows, from its window's title ("<tab> - Chromium"). Pages under
 * Playwright all report themselves visible and focused, so the window is how to tell which tab a
 * person switched to.
 */
async function shownTitle() {
  try {
    // The window in front: a sign-in popup in its own window, or the main one. When another
    // program is in front, there is no telling, and the agent's tab stays.
    const { stdout } = await run('xdotool', ['getactivewindow', 'getwindowname'])
    const name = stdout.trim()
    return name.endsWith(' - Chromium') ? name.slice(0, -' - Chromium'.length) : undefined
  } catch {
    return undefined
  }
}

/** Set when the tab on screen shares its title with another, so the agent cannot be sure. */
let ambiguous = false

/**
 * JavaScript dialogs (alert, confirm, prompt) waiting for an answer, by tab, held for
 * browser_dialog. A page with one open answers nothing until it is answered.
 */
const dialogs = new Map()
/** Counts dialogs opened, so an action blocked by one can tell it came. */
let dialogsOpened = 0
/** Called when a dialog opens. */
const dialogWaiters = new Set()

/** Keeps a page's dialogs open (unanswered, Playwright would dismiss them at once) and forgets them
 * once answered, by the agent or by a person on screen, or once their tab closes. */
function watchDialogs(each) {
  each.on('dialog', (opened) => {
    dialogs.set(each, opened)
    dialogsOpened += 1
    for (const wake of dialogWaiters) wake(each)
  })
  each.on('close', () => dialogs.delete(each))
  each
    .context()
    .newCDPSession(each)
    .then(async (session) => {
      session.on('Page.javascriptDialogClosed', () => dialogs.delete(each))
      await session.send('Page.enable')
    })
    .catch(() => {})
}

/** Resolves when the next dialog opens on a tab `concerns` accepts; `stop` forgets it. */
function nextDialog(concerns) {
  let wake
  const opened = new Promise((resolve) => {
    wake = (owner) => {
      if (concerns(owner)) resolve(owner)
    }
  })
  dialogWaiters.add(wake)
  return { opened, stop: () => dialogWaiters.delete(wake) }
}

/**
 * Which dialogs can block an action begun now: those of the tab it acts on, and of tabs it
 * opens. A dialog in another tab does not stop it (the answer mentions it instead).
 */
function concernsAction() {
  const acting = page
  const before = new Set(context?.pages() ?? [])
  return (owner) => !acting || owner === acting || !before.has(owner)
}

const DIALOG = Symbol('dialog')

/**
 * Which action a piece of work belongs to. An action a dialog interrupted keeps running in the
 * background once the dialog is answered; by then newer actions have run, and it must not
 * overwrite what they saw.
 */
const acting = new AsyncLocalStorage()
let latestAction = 0
const superseded = () => {
  const mine = acting.getStore()
  return mine !== undefined && mine !== latestAction
}

/**
 * Waits for `action`, or until a dialog opens (then DIALOG): an action that opened one (a confirm
 * button) only finishes once it is answered, and one a dialog blocked would wait as long. Either is
 * left to finish then.
 */
async function untilDialog(action, concerns = concernsAction()) {
  const next = nextDialog(concerns)
  const done = Promise.resolve(action)
  done.catch(() => {})
  try {
    return await Promise.race([done, next.opened.then(() => DIALOG)])
  } finally {
    next.stop()
  }
}

/** What the agent reads about `p`'s open dialog, if it has one. */
function dialogNote(p) {
  const open = dialogs.get(p)
  return open
    ? `${open.type() === 'alert' ? 'An' : 'A'} ${open.type()} dialog is open: "${open.message()}". Answer it with browser_dialog before anything else.`
    : undefined
}

/** The tab the agent acts on: the one on screen, which a person may have switched to. */
async function current() {
  const ctx = await browser()
  const shown = await shownTitle()
  if (shown !== undefined) {
    // Chromium shows a page without a title by its address, without the scheme. A tab a dialog
    // holds cannot give its title, so its last known one stands in.
    // ...and without the slash of a site's root: "host:8000", not "host:8000/".
    const address = (each) => each.url().replace(/^[a-z]+:\/\//, '').replace(/^([^/]+)\/$/, '$1')
    const label = async (each) =>
      // While any dialog is open, no page is asked: one dialog can hold several (a popup and its
      // opener), and answering it must never wait on them.
      (dialogs.size > 0 ? titles.get(each) : await titleOf(each).catch(() => '')) || address(each)
    const labels = await Promise.all(ctx.pages().map(label))
    let matches = ctx.pages().filter((_, i) => labels[i] === shown)
    // No tab matches, and one is held by a dialog: that is the one on screen, title unknown.
    const held = ctx.pages().filter((each) => dialogs.has(each))
    if (matches.length === 0 && held.length === 1) matches = held
    // Tabs with the same title cannot be told apart; keep the agent's own then, and say so.
    // An action a dialog overtook must not move the selection from under newer ones.
    if (superseded()) return page
    if (matches.length === 1) page = matches[0]
    ambiguous = matches.length > 1
  } else {
    ambiguous = false
  }
  if (!page || page.isClosed()) page = ctx.pages().at(-1) ?? (await ctx.newPage())
  return page
}

/** Each tab's title when last read, for tabs a dialog holds (they cannot be asked). */
const titles = new WeakMap()

async function titleOf(p) {
  const title = await p.title()
  titles.set(p, title)
  return title
}

async function snapshot(p) {
  const tree = await p.ariaSnapshot({ mode: 'ai', timeout: ACTION_TIMEOUT })
  return { url: p.url(), title: await titleOf(p), tree }
}

/**
 * The lines of `tree` from line `from`, as many as fit in SNAPSHOT_LIMIT, with a note on how to
 * read on when they do not all fit. Playwright's snapshot covers the whole page, scrolled out of
 * view or not, so reading on is the way to the rest.
 */
function page_of(tree, from = 0) {
  const lines = tree.split('\n')
  const start = Math.min(Math.max(Math.trunc(from), 0), lines.length)
  let end = start
  let size = 0
  while (end < lines.length && (end === start || size + lines[end].length + 1 <= SNAPSHOT_LIMIT)) {
    size += lines[end].length + 1
    end += 1
  }
  const shown = lines.slice(start, end).join('\n')
  if (start === 0 && end === lines.length) return shown
  const more = end < lines.length ? ` Call browser_snapshot with from=${end} for the rest.` : ''
  return `${shown}\n[Lines ${start}–${end - 1} of ${lines.length}.${more}]`
}

/** What the agent sees after acting on `p`: the tab the action opened, if any, in full. */
async function after(p) {
  const now = await current()
  if (now !== p) {
    const why = p.isClosed() ? 'The tab closed' : 'The action opened another tab'
    return `${why}; this is the current one now.\n${await look(now, { full: true })}`
  }
  return look(p)
}

/** The page as the agent should see it now: all of it, or what changed since its last look. */
async function look(p, { full = false } = {}) {
  // The page is blocked until its dialog is answered: a snapshot would only wait.
  const blocked = dialogNote(p)
  if (blocked) return `URL: ${p.url()}\n${blocked}`
  await p.waitForLoadState('domcontentloaded', { timeout: ACTION_TIMEOUT }).catch(() => {})
  const now = await snapshot(p)
  if (superseded()) refuse('This action was overtaken by a newer one.')
  const before = seen.get(p)
  seen.set(p, now)
  refsFrom = p
  const note = ambiguous
    ? '\n(Another tab has the same title, so this may not be the tab on screen. Use browser_tabs to list and switch.)'
    : ''
  // Other tabs' dialogs do not block this one, but the agent should know.
  const elsewhere = [...dialogs.keys()].filter((each) => each !== p && !each.isClosed())
  const other = elsewhere.length > 0 ? `\n(${elsewhere.length === 1 ? 'Another tab has' : `${elsewhere.length} other tabs have`} a dialog open; see browser_tabs.)` : ''
  const head = `URL: ${now.url}\nTitle: ${now.title}${note}${other}`
  if (full || !before || before.url !== now.url) return `${head}\n\n${page_of(now.tree)}`
  const oldLines = before.tree.split('\n')
  const newLines = now.tree.split('\n')
  const old = new Set(oldLines)
  const fresh = new Set(newLines)
  const added = [...fresh].filter((line) => !old.has(line))
  const removed = [...old].filter((line) => !fresh.has(line)).length
  if (before.tree === now.tree) return `${head}\n\nNothing on the page changed.`
  // Lines both have, in another order (a sorted or shuffled list): only the whole snapshot shows it.
  const kept = (lines, other) => lines.filter((line) => other.has(line)).join('\n')
  if (kept(oldLines, fresh) !== kept(newLines, old)) {
    return `${head}\n\nThe page changed, its order too:\n${page_of(now.tree)}`
  }
  const gone = removed > 0 ? `\n(${removed} lines are gone.)` : ''
  return `${head}\n\nChanged since your last look:\n${page_of(added.join('\n')).replace(/ Call browser_snapshot with from=\d+ for the rest\./, ' Call browser_snapshot for the whole page.')}${gone}`
}

/** The element with the ref `value` in the latest snapshot. Refs of an older page fail at once. */
async function ref(p, value) {
  const name = text(value, 'the ref of an element, such as e12, from a snapshot')
  // Another tab has refs of its own, maybe the same names for other elements.
  if (p !== refsFrom) {
    refuse('The tab on screen changed since your last snapshot (a person or the page switched it). Take a browser_snapshot, then use a ref from it.')
  }
  const element = p.getByRef(name)
  const before = dialogsOpened
  const count = await element.count()
  // A dialog came while this waited: the page changed under the agent, which should look again.
  if (dialogsOpened !== before) refuse('A dialog opened. Take a browser_snapshot.')
  if (count === 0) {
    refuse(`No element has the ref ${name} now. Take a browser_snapshot and use a ref from it.`)
  }
  return element
}

/**
 * Runs `act` on `p` and follows a tab or window it opens (target=_blank, a sign-in popup, a form
 * that submits into a new tab). Chromium lists a new tab at once; Playwright hands it over only
 * after its first response, however slow that is.
 */
async function followingNewTabs(p, act) {
  const ctx = p.context()
  let tab = null
  const take = (opened) => {
    tab = opened
  }
  ctx.on('page', take)
  const targets = await ctx.newCDPSession(p)
  const pageTargets = async () =>
    new Set((await targets.send('Target.getTargets')).targetInfos.filter((t) => t.type === 'page').map((t) => t.targetId))
  try {
    const before = await pageTargets()
    await untilDialog(act())
    await new Promise((resolve) => setTimeout(resolve, 150))
    // An action that closed its own tab (a popup's "Done") opened nothing, and its session is gone.
    // One that opened a dialog waits on it, and the page answers nothing until it is answered.
    const fresh = !p.isClosed() && !dialogs.has(p) && [...(await pageTargets())].some((id) => !before.has(id))
    if (fresh && !tab) await ctx.waitForEvent('page', { timeout: 30_000 }).catch(() => null)
  } finally {
    ctx.off('page', take)
    // Not awaited: detaching from a page held by a dialog would wait on it too.
    targets.detach().catch(() => {})
  }
  if (tab && !superseded()) {
    page = tab
    await tab.bringToFront()
  }
}

const browserActions = {
  async browser_navigate({ url }) {
    const target = text(url, 'a URL')
    if (!/^(https?:|about:)/i.test(target)) refuse('Give an http or https URL.')
    const p = await current()
    await p.goto(target, { waitUntil: 'domcontentloaded', timeout: 30_000 })
    return { text: await look(p, { full: true }) }
  },
  async browser_snapshot({ from = 0 }) {
    const p = await current()
    if (from === 0) return { text: await look(p, { full: true }) }
    const blocked = dialogNote(p)
    if (blocked) return { text: `URL: ${p.url()}\n${blocked}` }
    const now = await snapshot(p)
    if (superseded()) refuse('This action was overtaken by a newer one.')
    seen.set(p, now)
    refsFrom = p
    return { text: `URL: ${now.url}\nTitle: ${now.title}\n\n${page_of(now.tree, number(from, 'from'))}` }
  },
  async browser_click({ ref: target, button = 'left', double = false }) {
    const p = await current()
    const element = await ref(p, target)
    await followingNewTabs(p, () => element.click({ button, clickCount: double ? 2 : 1, timeout: ACTION_TIMEOUT }))
    return { text: await after(p) }
  },
  async browser_type({ ref: target, text: typed, submit = false }) {
    const p = await current()
    const field = await ref(p, target)
    await field.fill(typeof typed === 'string' ? typed : refuse('Give the text to type.'), { timeout: ACTION_TIMEOUT })
    if (submit) await followingNewTabs(p, () => field.press('Enter', { timeout: ACTION_TIMEOUT }))
    return { text: await after(p) }
  },
  async browser_press({ key }) {
    const p = await current()
    const pressed = text(key, 'a key, such as Enter or Control+A')
    await followingNewTabs(p, () => p.keyboard.press(pressed))
    return { text: await after(p) }
  },
  async browser_select({ ref: target, values }) {
    if (!Array.isArray(values) || values.some((value) => typeof value !== 'string')) refuse('Give the values to select.')
    const p = await current()
    await (await ref(p, target)).selectOption(values, { timeout: ACTION_TIMEOUT })
    return { text: await look(p) }
  },
  async browser_scroll({ ref: target, direction = 'down', amount = 600 }) {
    const p = await current()
    if (target) {
      await (await ref(p, target)).scrollIntoViewIfNeeded({ timeout: ACTION_TIMEOUT })
    } else {
      const delta = number(amount, 'amount') * (direction === 'up' ? -1 : 1)
      await p.mouse.wheel(0, delta)
    }
    return { text: await look(p) }
  },
  async browser_tabs({ action = 'list', index, url }) {
    const ctx = await browser()
    const pages = () => ctx.pages()
    const pick = () => pages()[number(index, 'the index of a tab')] ?? refuse('There is no tab with that index.')
    if (action === 'open') {
      const opened = await ctx.newPage()
      if (superseded()) refuse('This action was overtaken by a newer one.')
      page = opened
      if (url) await page.goto(text(url, 'a URL'), { waitUntil: 'domcontentloaded', timeout: 30_000 })
      return { text: await look(page, { full: true }) }
    }
    if (action === 'switch') {
      const picked = pick()
      if (superseded()) refuse('This action was overtaken by a newer one.')
      page = picked
      await page.bringToFront()
      return { text: await look(page, { full: true }) }
    }
    if (action === 'close') {
      const closing = pick()
      // Closing the last tab closes the browser: say so rather than open a tab while it goes.
      if (pages().length === 1) {
        await ctx.close()
        return { text: 'Closed the last tab, and with it the browser. The next browser action opens it again.' }
      }
      await closing.close()
      page = null
    } else if (action !== 'list') {
      refuse('The action is list, open, switch or close.')
    }
    const open = await current()
    const list = await Promise.all(
      pages().map(async (each, i) => {
        const title = dialogs.has(each) ? '(a dialog is open)' : dialogs.size > 0 ? (titles.get(each) ?? '') : await titleOf(each)
        return `${i}: ${title} — ${each.url()}${each === open ? ' (current)' : ''}`
      }),
    )
    return { text: list.join('\n') }
  },
  async browser_wait({ text: wanted, seconds = 5 }) {
    const p = await current()
    // Playwright reads a timeout of 0 as none at all; a wait always ends.
    const limit = Math.min(Math.max(number(seconds, 'seconds'), 0.5), 30) * 1000
    if (wanted) {
      await p.getByText(text(wanted, 'the text to wait for')).first().waitFor({ timeout: limit })
    } else {
      await p.waitForTimeout(limit)
    }
    return { text: await look(p) }
  },
  async browser_dialog({ accept = true, text: answer }) {
    const p = await current()
    const owner = dialogs.has(p) ? p : [...dialogs.keys()][0]
    const open = (owner && dialogs.get(owner)) ?? refuse('No dialog is open.')
    dialogs.delete(owner)
    if (owner !== p) page = owner
    if (accept) await open.accept(typeof answer === 'string' ? answer : undefined)
    else await open.dismiss()
    return { text: `${accept ? 'Accepted' : 'Dismissed'} the ${open.type()} dialog.\n${await look(await current())}` }
  },
  async browser_screenshot() {
    const p = await current()
    let jpeg = await p.screenshot({ type: 'jpeg', quality: 70, scale: 'css' })
    // Zoom can make a page wider than the window: keep screenshots at most MAX_WIDTH wide, and
    // report the size of the image itself.
    if (jpegSize(jpeg).width > MAX_WIDTH) {
      jpeg = await capture('ffmpeg', [
        '-loglevel', 'error', '-i', 'pipe:0', '-vf', `scale=${MAX_WIDTH}:-2`,
        '-q:v', '5', '-f', 'image2pipe', '-vcodec', 'mjpeg', '-',
      ], jpeg)
    }
    const { width, height } = jpegSize(jpeg)
    return {
      text: `The page, ${width}×${height} pixels.`,
      image: { data: jpeg.toString('base64'), mime: 'image/jpeg', width, height },
    }
  },
}

async function handle(request) {
  const action = request?.action
  const params = request?.params ?? {}
  try {
    const act = browserActions[action] ?? refuse(`There is no action ${action}.`)
    // Follow the tab on screen first: the dialog checks below are about the tab acted on.
    if (context) await current()
    if (action !== 'browser_dialog' && action !== 'browser_snapshot' && action !== 'browser_tabs') {
      const note = page && dialogNote(page)
      if (note) refuse(note)
    }
    // A dialog that opens meanwhile on this tab or one this action opens (from a timer, or from
    // the action) blocks it: answer now, with the dialog, rather than wait on it. The action is
    // left to finish once it is gone, without touching what newer actions saw.
    latestAction += 1
    const mine = latestAction
    const concerns = concernsAction()
    const result = await acting.run(mine, () => untilDialog(act(params), concerns))
    if (result === DIALOG) {
      const owner = [...dialogs.keys()].find((each) => concerns(each)) ?? (await current())
      return { ok: true, text: await look(owner) }
    }
    return { ok: true, ...result }
  } catch (error) {
    // Errors from Playwright carry a call log after the first lines; the agent needs the gist.
    const message = String(error?.message ?? error).split('\n').slice(0, 3).join('\n')
    return { ok: false, error: message }
  }
}

/** True when another daemon is alive; otherwise claims the pid file for this one. */
function anotherDaemon() {
  try {
    const pid = Number(readFileSync(PIDFILE, 'utf8'))
    // After the box slept, the id may belong to another program now: only a live daemon counts.
    const command = readFileSync(`/proc/${pid}/cmdline`, 'utf8')
    if (pid && pid !== process.pid && command.includes('drive.mjs') && command.includes('--daemon')) {
      return true
    }
  } catch {
    // No pid file, or its daemon is gone (the box slept): this one takes over.
  }
  writeFileSync(PIDFILE, String(process.pid))
  return false
}

function serve() {
  if (anotherDaemon()) return
  rmSync(SOCKET, { force: true })
  let queue = Promise.resolve()
  createServer((req, res) => {
    let body = ''
    req.on('data', (chunk) => (body += chunk))
    req.on('end', () => {
      // One action at a time: they share one browser.
      queue = queue.then(async () => {
        let answer
        try {
          answer = await handle(JSON.parse(body))
        } catch {
          answer = { ok: false, error: 'Tuttofare sent an action it could not read.' }
        }
        res.end(JSON.stringify(answer))
      })
    })
  }).listen(SOCKET)
}

// --- The command ---------------------------------------------------------------------------

function ask(body) {
  return new Promise((resolve, reject) => {
    const req = request({ socketPath: SOCKET, method: 'POST', path: '/' }, (res) => {
      let data = ''
      res.on('data', (chunk) => (data += chunk))
      res.on('end', () => resolve(data))
    })
    req.on('error', reject)
    req.end(body)
  })
}

async function viaDaemon(body) {
  try {
    return await ask(body)
  } catch {
    spawn(process.execPath, [fileURLToPath(import.meta.url), '--daemon'], { detached: true, stdio: 'ignore' }).unref()
  }
  for (let attempt = 0; attempt < 100; attempt++) {
    await new Promise((resolve) => setTimeout(resolve, 100))
    try {
      return await ask(body)
    } catch {
      // Not listening yet.
    }
  }
  return JSON.stringify({ ok: false, error: 'The browser helper did not start. Try again.' })
}

async function main() {
  if (process.argv[2] === '--daemon') return serve()
  const body = process.argv[2] ?? ''
  let request
  try {
    request = JSON.parse(body)
  } catch {
    process.stdout.write(JSON.stringify({ ok: false, error: 'Usage: tuttofare-drive \'{"action": ..., "params": {...}}\'' }))
    return undefined
  }
  const local = desktop[request?.action]
  if (!local) return process.stdout.write(await viaDaemon(body))
  try {
    process.stdout.write(JSON.stringify({ ok: true, ...(await local(request.params ?? {})) }))
  } catch (error) {
    process.stdout.write(JSON.stringify({ ok: false, error: String(error?.message ?? error) }))
  }
  return undefined
}

await main()
