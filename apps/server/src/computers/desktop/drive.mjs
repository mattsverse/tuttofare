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
import { makeRecorder } from './record.mjs'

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
  const watchNavigation = (each) => {
    // A page asking for HTTP credentials gets Chromium's own sign-in prompt, outside any page:
    // until it gets an answer, typing that no page receives may go there.
    // Any frame of it, or anything it loads, may ask: a frame's challenge lasts until that frame
    // loads something else or goes away, another's until the tab goes to another page.
    each.on('response', (response) => {
      const asks = response.status() === 401 && Boolean(response.headers()['www-authenticate'])
      const navigation = response.request().isNavigationRequest()
      const key = navigation ? response.frame() : each
      if (asks) authAsked.add(key)
      else if (navigation) {
        authAsked.delete(key)
        if (response.frame() === each.mainFrame()) authAsked.delete(each)
      }
    })
    each.on('framedetached', (frame) => authAsked.delete(frame))
    each.on('close', () => {
      authAsked.delete(each)
      for (const frame of each.frames()) authAsked.delete(frame)
    })
    each.on('framenavigated', (frame) => {
      lastFrameChangedAt = Date.now()
      if (frame === lastKeyFrame) lastKeyFrameChangedAt = Date.now()
      if (frame === each.mainFrame()) lastNavigatedAt = Date.now()
    })
    each.on('framedetached', (frame) => {
      lastFrameChangedAt = Date.now()
      if (frame === lastKeyFrame) lastKeyFrameChangedAt = Date.now()
    })
  }
  context.on('page', (opened) => {
    page = opened
    watchDialogs(opened)
    watchNavigation(opened)
  })
  for (const each of context.pages()) {
    watchDialogs(each)
    watchNavigation(each)
  }
  // For Teach: each page hands the fingerprint of a secret value over as it takes it, so a page
  // that goes away at once (a form sent right after the last key) cannot take it along.
  await context.exposeBinding('__tuttofareKeepPrint', (_source, print) => {
    if (typeof print === 'string') secretPrints.add(print)
  })
  // So are the times a key landed in a secret field and of the last paste: the page may be gone
  // (a code field that sends itself) before the recorder asks.
  await context.exposeBinding('__tuttofareKeepTimes', (source, times) => {
    // The frame the last key went into: if it goes to another document or away, what it got
    // cannot be told any more.
    if (Number.isFinite(times?.keyAt) && source?.frame) lastKeyFrame = source.frame
    if (Number.isFinite(times?.secretKeyAt)) lastSecretKeyAt = Math.max(lastSecretKeyAt, times.secretKeyAt)
    if (Number.isFinite(times?.pastedAt)) lastPastedAt = Math.max(lastPastedAt, times.pastedAt)
    if (Number.isFinite(times?.opaqueKeyAt)) lastOpaqueKeyAt = Math.max(lastOpaqueKeyAt, times.opaqueKeyAt)
  })
  // For Teach: when the keyboard focus last moved in each document, so typing that a page moved
  // on to another field by itself is noticed.
  await context.addInitScript(watchFocus)
  for (const each of context.pages()) {
    for (const frame of each.frames()) await frame.evaluate(watchFocus).catch(() => {})
  }
  return context
}

/** Fields Chromium said host a shadow root. */
const shadowHosts = new Map()

/**
 * Whether the field named `id` (its data-tuttofare-field) hosts a shadow root, closed ones too,
 * from Chromium's own view of the tab's documents. A field it cannot find (in a frame of another
 * site, say) counts as one.
 */
async function hostsShadowRoot(p, id) {
  if (shadowHosts.has(id)) return shadowHosts.get(id)
  const session = await p.context().newCDPSession(p)
  try {
    const { root } = await session.send('DOM.getDocument', { depth: -1, pierce: true })
    const find = (node) => {
      const attributes = node.attributes ?? []
      for (let i = 0; i < attributes.length; i += 2) {
        if (attributes[i] === 'data-tuttofare-field' && attributes[i + 1] === id) return node
      }
      for (const child of [...(node.children ?? []), ...(node.shadowRoots ?? []), ...(node.contentDocument ? [node.contentDocument] : [])]) {
        const found = find(child)
        if (found) return found
      }
      return null
    }
    const node = find(root)
    const hosts = node === null || (node.shadowRoots?.length ?? 0) > 0
    // Only a yes is kept: a component may attach a shadow root to its host later.
    if (hosts && node !== null) shadowHosts.set(id, true)
    return hosts
  } finally {
    await session.detach().catch(() => {})
  }
}

/**
 * Remembers in the document a fingerprint of each marked field's value, and marks every field
 * (open shadow roots included) that holds one: a page that swaps a field for a new one keeps it
 * covered.
 */
function rememberSecrets(known) {
  if (!window.__tuttofareRemember) watchFocus()
  const seen = window.__tuttofareSecrets
  for (const print of known) seen.add(print)
  // A field whose value could not be read, gone from the page or hidden (swapped for another, a
  // step of a form moved past): what it held may show anywhere now.
  let opaqueGone = false
  for (const host of window.__tuttofareOpaqueHosts ?? []) {
    const shown = host.isConnected && (host.checkVisibility() || getComputedStyle(host).display === 'contents')
    if (shown) continue
    window.__tuttofareOpaqueHosts.delete(host)
    opaqueGone = true
  }
  const fingerprint = (text) => {
    let hash = 2166136261
    for (const character of text) hash = Math.imul(hash ^ character.codePointAt(0), 16777619)
    return `${(hash >>> 0).toString(36)}:${text.length}`
  }
  const all = (selector) => {
    const found = []
    const roots = [document]
    for (let i = 0; i < roots.length; i++) {
      found.push(...roots[i].querySelectorAll(selector))
      for (const element of roots[i].querySelectorAll('*')) if (element.shadowRoot) roots.push(element.shadowRoot)
    }
    return found
  }
  const valueOf = (element) =>
    typeof element.value === 'string' ? element.value : element.isContentEditable ? element.innerText : ''
  for (const element of all('[data-tuttofare-secret]')) window.__tuttofareRemember(element)
  if (seen.size === 0) return { prints: [], opaqueGone }
  for (const element of all('input, textarea, [contenteditable]')) {
    if (element.hasAttribute('data-tuttofare-secret')) continue
    const value = valueOf(element)
    if (value && seen.has(fingerprint(value))) {
      element.setAttribute('data-tuttofare-secret', '')
      element.setAttribute('autocomplete', 'off')
      if (element.isContentEditable) element.setAttribute('data-tuttofare-opaque', 'open')
    }
  }
  return { prints: [...seen], opaqueGone }
}

/** Notes in the document when its keyboard focus last moved, and when it last got a paste (epoch ms). */
function watchFocus() {
  if (window.__tuttofareRemember !== undefined) return
  window.__tuttofareFocusAt ??= 0
  window.__tuttofarePasteAt ??= 0
  window.addEventListener('focusin', () => {
    window.__tuttofareFocusAt = Date.now()
  }, true)
  // What a secret field holds is remembered as it changes, before the page's own handlers run
  // (one may swap the field for another holding the same value, as "Show password" does).
  window.__tuttofareSecrets ??= new Set()
  window.__tuttofareRemember = (element) => {
    const value = typeof element.value === 'string' ? element.value : element.isContentEditable ? element.innerText : ''
    if (!value) return
    let hash = 2166136261
    for (const character of value) hash = Math.imul(hash ^ character.codePointAt(0), 16777619)
    const print = `${(hash >>> 0).toString(36)}:${value.length}`
    if (!window.__tuttofareSecrets.has(print)) {
      window.__tuttofareSecrets.add(print)
      void window.__tuttofareKeepPrint?.(print)
    }
  }
  window.__tuttofareSecretKeyAt ??= 0
  /**
   * Marks `target` when it looks like a secret field (marked already, a password, a secret
   * autocomplete token, or anything that is not a plain field nor inert), at once, before the
   * page's own handlers run. True when it does.
   */
  const markIfSecret = (target) => {
    if (!(target instanceof Element)) return false
    const tokens = (target.getAttribute('autocomplete') ?? '').toLowerCase().split(/\s+/)
    const plain = ['INPUT', 'TEXTAREA'].includes(target.tagName) || target.isContentEditable
    const inert = ['BUTTON', 'A', 'SELECT', 'BODY', 'HTML', 'SUMMARY', 'IMG', 'VIDEO', 'AUDIO'].includes(target.tagName)
    const secret =
      target.closest('[data-tuttofare-secret]') !== null ||
      (target.tagName === 'INPUT' && target.type === 'password') ||
      tokens.some((token) => token === 'current-password' || token === 'new-password' || token === 'one-time-code' || token.startsWith('cc-')) ||
      (!plain && !inert)
    if (!secret) return false
    if (!target.hasAttribute('data-tuttofare-secret') && target.closest('[data-tuttofare-secret]') === null) {
      target.setAttribute('data-tuttofare-secret', '')
      target.setAttribute('autocomplete', 'off')
      // Its inside may not be seen (a closed shadow root): cover the page for it.
      if (!plain) target.setAttribute('data-tuttofare-opaque', 'closed')
      else if (target.isContentEditable) target.setAttribute('data-tuttofare-opaque', 'open')
    }
    return true
  }
  // A key that lands in a secret field is noted at once, and the field marked, before the page
  // can move the focus on (one box per digit): the recorder, a moment later, may find another.
  window.addEventListener('keydown', (event) => {
    if (event.ctrlKey || event.altKey || event.metaKey) return
    const target = event.composedPath()[0]
    // Where each key went, for a check that finds the focus elsewhere already.
    if (target instanceof Element) {
      target.dataset.tuttofareField ||= Math.random().toString(36).slice(2)
      window.__tuttofareLastKey = { target, at: Date.now() }
      void window.__tuttofareKeepTimes?.({ keyAt: window.__tuttofareLastKey.at })
    }
    if (!markIfSecret(target)) return
    window.__tuttofareSecretKeyAt = Date.now()
    // A field whose value cannot be read (its own field hidden in a closed shadow root) leaves no
    // fingerprint: what it holds may turn up anywhere after the page moves on.
    const readable = ['INPUT', 'TEXTAREA'].includes(target.tagName) || target.isContentEditable
    if (!readable) (window.__tuttofareOpaqueHosts ??= new Set()).add(target)
    void window.__tuttofareKeepTimes?.({
      secretKeyAt: window.__tuttofareSecretKeyAt,
      ...(readable ? {} : { opaqueKeyAt: window.__tuttofareSecretKeyAt }),
    })
  }, true)
  // Whatever goes into a secret field (typed, pasted however, filled in) is marked and remembered
  // before the page's own handlers can swap the field or leave the page.
  window.addEventListener('input', (event) => {
    const target = event.composedPath()[0]
    if (!markIfSecret(target)) return
    window.__tuttofareRemember(target.closest('[data-tuttofare-secret]') ?? target)
  }, true)
  // However the paste came (a shortcut, a menu by mouse or by keyboard).
  window.addEventListener('paste', (event) => {
    window.__tuttofarePasteAt = Date.now()
    // The page may take the paste over itself (no input event follows): what is pasted into a
    // secret field is remembered from the clipboard, now.
    if (markIfSecret(event.composedPath()[0])) {
      const text = event.clipboardData?.getData('text') ?? ''
      if (text) window.__tuttofareRemember({ value: text })
    }
    void window.__tuttofareKeepTimes?.({ pastedAt: window.__tuttofarePasteAt })
  }, true)
  // A page may move the focus on in answer to input or a paste, inside a shadow root too, where
  // focusin does not show it: compare the focused element before and after the page answered.
  const deepest = () => {
    let element = document.activeElement
    while (element?.shadowRoot?.activeElement) element = element.shadowRoot.activeElement
    return element
  }
  for (const type of ['input', 'paste', 'keydown']) {
    window.addEventListener(type, () => {
      const before = deepest()
      const check = () => {
        if (deepest() !== before) window.__tuttofareFocusAt = Date.now()
      }
      setTimeout(check, 0)
      setTimeout(check, 100)
    }, true)
  }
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
/** Fingerprints of every secret value any page has held: a page loaded afresh learns them too. */
const secretPrints = new Set()
/** When a key last landed in a secret field, and when anything was last pasted, in any page (epoch ms). */
let lastSecretKeyAt = 0
let lastPastedAt = 0
/** When a key last landed in a secret field whose value cannot be read (epoch ms). */
let lastOpaqueKeyAt = 0
/** When a tab last went to another document (epoch ms): a check made after cannot see the one before. */
let lastNavigatedAt = 0
/** When any frame of any tab, iframes included, last went to another document or went away (epoch ms). */
let lastFrameChangedAt = 0
/** The frame the last key went into, and when it last went to another document or away (epoch ms). */
let lastKeyFrame = null
let lastKeyFrameChangedAt = 0
/** Tabs and frames that asked for HTTP credentials, which Chromium takes in its own sign-in prompt. */
const authAsked = new Set()
/** Fields that hold secrets by their kind, whoever filled them. */
const SECRET_INPUTS =
  'input[type=password], input[autocomplete*="one-time-code" i], input[autocomplete*="cc-" i], input[autocomplete*="password" i]'
/** Whether the last `current()` knew for sure which tab is on screen: the recorder's checks need it. */
let certain = false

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
    certain = matches.length === 1
  } else {
    ambiguous = false
    certain = false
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
  // For the Teach recorder, not agents: what a person clicked in our Chromium, and whether they
  // are typing into a secret. The point is on the screen; the page sits below the browser's bar.
  async browser_element_at({ x, y }) {
    const p = await current()
    if (dialogs.has(p)) return { text: '' }
    const found = await p.evaluate(
      ([sx, sy]) => {
        // Window sizes are in screen pixels, the page's in CSS pixels: they differ by the page's
        // zoom (the desktop itself is not scaled, so the zoom is devicePixelRatio).
        const zoom = window.devicePixelRatio
        const side = window.outerWidth - window.innerWidth * zoom
        const above = window.outerHeight - window.innerHeight * zoom
        // More around the page than toolbars (a side panel, docked DevTools): where it sits is unknown.
        if (side > 16 || above > 160) return ''
        const left = window.screenX + side / 2
        const top = window.screenY + above
        const element = document.elementFromPoint((sx - left) / zoom, (sy - top) / zoom)
        if (!element) return ''
        const target = element.closest('a,button,input,select,textarea,[role],label') ?? element
        const role = target.getAttribute('role') ?? target.tagName.toLowerCase()
        // Nothing of a secret field, or of what holds one, is read out: its text may be the secret.
        const secret =
          element.closest('[data-tuttofare-secret]') ||
          target.closest('[data-tuttofare-secret]') ||
          (target !== document.body && target !== document.documentElement && target.querySelector('[data-tuttofare-secret]')) ||
          (target.tagName === 'INPUT' && target.type === 'password')
        if (secret) return `${role} (a secret field)`
        // The page itself: its text is everything on it, secrets included.
        if (target === document.body || target === document.documentElement) return role
        const name = (target.getAttribute('aria-label') ?? target.innerText ?? target.value ?? '').trim().slice(0, 60)
        return name ? `${role} "${name}"` : role
      },
      [number(x, 'x'), number(y, 'y')],
    )
    return { text: found ? `${found} (${p.url()})` : '' }
  },
  /**
   * The field with the keyboard focus in the current tab, followed into frames and shadow roots:
   * whether it holds a secret (a password, a one-time code, a card). A secret field, or any field
   * when `protect` (protected text goes there), is marked so `browser_secret_boxes` finds it while
   * it is on the page. Any doubt counts as a secret, unmarked.
   */
  async browser_focused_field({ protect = false } = {}) {
    const p = await current()
    if (dialogs.has(p) || !certain) return { text: '', field: { secret: true, marked: false } }
    try {
      // When the focus last moved in the tab; a document not yet watched could have moved it any time.
      let movedAt = 0
      let secretKeyAt = 0
      for (const frame of p.frames()) {
        secretKeyAt = Math.max(secretKeyAt, (await frame.evaluate(() => window.__tuttofareSecretKeyAt)) ?? 0)
        const at = await frame.evaluate(() => window.__tuttofareFocusAt)
        movedAt = at === undefined ? Infinity : Math.max(movedAt, at)
        if (at === undefined) await frame.evaluate(watchFocus)
      }
      // A key that went to an element no longer focused (the page moved on at once): what it went
      // into must be told too. Gone, it counts as a secret; editable text or the page itself may
      // hide a field in a closed shadow root, which Chromium can tell.
      for (const frame of p.frames()) {
        const last = await frame.evaluate(() => {
          const key = window.__tuttofareLastKey
          if (!key || Date.now() - key.at > 5_000) return null
          let focused = document.activeElement
          while (focused?.shadowRoot?.activeElement) focused = focused.shadowRoot.activeElement
          if (key.target === focused) return null
          const node = key.target
          return {
            at: key.at,
            id: node.dataset.tuttofareField,
            // A plain input was readable, and a secret one marked already: only another element
            // gone leaves its value untold.
            gone: !node.isConnected && !['INPUT', 'TEXTAREA'].includes(node.tagName),
            host: node.isContentEditable || node === document.body || node === document.documentElement,
            marked: node.hasAttribute('data-tuttofare-secret'),
          }
        })
        // A marked element is covered already, unless it is editable text or the page, which may
        // hide a field drawing past it: those are asked about too.
        if (!last || (last.marked && !last.host)) continue
        let hidden = last.gone
        if (!hidden && last.host && last.id) hidden = await hostsShadowRoot(p, last.id)
        if (!hidden) continue
        secretKeyAt = Math.max(secretKeyAt, last.at)
        lastSecretKeyAt = Math.max(lastSecretKeyAt, last.at)
        lastOpaqueKeyAt = Math.max(lastOpaqueKeyAt, last.at)
        await frame.evaluate(() => {
          const node = window.__tuttofareLastKey?.target
          if (!node?.isConnected) return
          node.setAttribute('data-tuttofare-secret', '')
          node.setAttribute('data-tuttofare-opaque', 'closed')
          ;(window.__tuttofareOpaqueHosts ??= new Set()).add(node)
        })
      }
      for (const frame of p.frames()) {
        const handle = await frame.evaluateHandle(() => {
          if (!document.hasFocus()) return null
          let element = document.activeElement
          while (element?.shadowRoot?.activeElement) element = element.shadowRoot.activeElement
          // Focus in a child frame: that frame answers for it.
          if (!element || element.tagName === 'IFRAME' || element.tagName === 'FRAME') return null
          return element
        })
        const element = handle.asElement()
        if (!element) {
          await handle.dispose()
          continue
        }
        // Names the field, so the recorder can tell when typing moved on to another one, and so
        // Chromium can be asked about it.
        const probe = await element.evaluate((node) => {
          node.dataset.tuttofareField ||= Math.random().toString(36).slice(2)
          return {
            id: node.dataset.tuttofareField,
            // Anything but a plain field may hide one in a closed shadow root, which no script can
            // see but Chromium can.
            field: ['INPUT', 'TEXTAREA'].includes(node.tagName),
          }
        })
        const opaque = !probe.field && (await hostsShadowRoot(p, probe.id))
        const field = await element.evaluate((input, [mark, opaque]) => {
          const tokens = (input.getAttribute('autocomplete') ?? '').toLowerCase().split(/\s+/)
          // Typing goes plainly into fields and editable text, and nowhere into buttons, links, menus
          // or the page itself. Any other focused element may hide its field (in a closed shadow
          // root, which no script can look into), so it cannot be told apart from a secret one.
          const plain = ['INPUT', 'TEXTAREA'].includes(input.tagName) || input.isContentEditable
          const inert = ['BUTTON', 'A', 'SELECT', 'BODY', 'HTML', 'SUMMARY', 'IMG', 'VIDEO', 'AUDIO'].includes(input.tagName)
          const hidden = opaque || (!plain && !inert)
          const secret =
            input.hasAttribute('data-tuttofare-secret') ||
            hidden ||
            (input.tagName === 'INPUT' && input.type === 'password') ||
            tokens.some((token) => token === 'current-password' || token === 'new-password' || token === 'one-time-code' || token.startsWith('cc-'))
          if (secret || mark) {
            input.setAttribute('data-tuttofare-secret', '')
            window.__tuttofareRemember?.(input)
            // Where a secret it hides may show: anywhere on the page (a closed shadow root can
            // draw outside its host), or within it and its children.
            if (opaque) {
              input.setAttribute('data-tuttofare-opaque', 'closed')
              // Its value cannot be read, editable text or not: track it as such, so it going
              // away or hidden withholds frames.
              ;(window.__tuttofareOpaqueHosts ??= new Set()).add(input)
              void window.__tuttofareKeepTimes?.({ opaqueKeyAt: Date.now() })
            }
            // Editable text may draw past its box (white-space: nowrap, say): measure what it draws.
            else if (hidden || input.isContentEditable) input.setAttribute('data-tuttofare-opaque', 'open')
            // Nor may the browser keep what goes in, or offer it again under the field later.
            input.setAttribute('autocomplete', 'off')
          }
          return { secret, marked: secret || mark, id: input.dataset.tuttofareField }
        }, [protect, opaque])
        await element.dispose()
        return { text: '', field: { ...field, movedAt, secretKeyAt: Math.max(secretKeyAt, lastSecretKeyAt), navigatedAt: lastNavigatedAt, opaqueKeyAt: lastOpaqueKeyAt, frameChangedAt: lastFrameChangedAt, keyFrameChangedAt: lastKeyFrameChangedAt } }
      }
      // No page has the focus: typing goes to the browser itself, its address bar, or to its own
      // sign-in prompt when a page asked for credentials: then it is a secret of unknown place.
      if (authAsked.size > 0) return { text: '', field: { secret: true, marked: false } }
      return { text: '', field: { secret: false, marked: false, id: 'browser', movedAt, secretKeyAt: Math.max(secretKeyAt, lastSecretKeyAt), navigatedAt: lastNavigatedAt, opaqueKeyAt: lastOpaqueKeyAt, frameChangedAt: lastFrameChangedAt, keyFrameChangedAt: lastKeyFrameChangedAt } }
    } catch {
      return { text: '', field: { secret: true, marked: false } }
    }
  },
  /**
   * Where the marked secret fields are on the screen now, in screen pixels, across every tab and
   * window (a popup may leave a field visible behind it; a hidden tab only covers more than
   * needed), frames and shadow roots. Fails when that cannot be told.
   */
  async browser_secret_boxes() {
    const ctx = await browser()
    const boxes = []
    let pastedAt = 0
    for (const [index, p] of ctx.pages().entries()) {
      if (dialogs.has(p)) throw new Error('A dialog is open.')
      // Window sizes are in screen pixels, the page's in CSS pixels: they differ by the page's zoom
      // (the desktop itself is not scaled, so the zoom is devicePixelRatio).
      const origin = await p.evaluate(() => {
        const zoom = window.devicePixelRatio
        const side = window.outerWidth - window.innerWidth * zoom
        const above = window.outerHeight - window.innerHeight * zoom
        return {
          left: window.screenX + side / 2,
          top: window.screenY + above,
          scale: zoom,
          // More around the page than toolbars (a side panel, docked DevTools): where it sits is unknown.
          known: side <= 16 && above <= 160,
        }
      })
      for (const frame of p.frames()) {
        pastedAt = Math.max(pastedAt, (await frame.evaluate(() => window.__tuttofarePasteAt)) ?? 0)
        // A page may replace a marked field with a new one holding the same value: each document
        // remembers a fingerprint of every marked field's value, and marks any field holding one.
        const remembered = await frame.evaluate(rememberSecrets, [...secretPrints])
        for (const print of remembered.prints) secretPrints.add(print)
        if (remembered.opaqueGone) lastFrameChangedAt = Date.now()
        // Secret fields holding anything are covered however it got there (pasted, filled in by
        // the browser, typed before): mark them too. `locator` pierces open shadow roots.
        for (const field of await frame.locator(SECRET_INPUTS).all()) {
          await field.evaluate((input) => {
            if (input.value) input.setAttribute('data-tuttofare-secret', '')
          })
        }
        for (const field of await frame.locator('[data-tuttofare-secret]').all()) {
          const reach = await field.evaluate((element) => {
            // Not drawn at all (display: none here or above): nothing of it shows. Without a box
            // of its own but drawn (display: contents) is another matter.
            if (!element.checkVisibility() && getComputedStyle(element).display !== 'contents') return { kind: 'gone' }
            const kind = element.getAttribute('data-tuttofare-opaque')
            if (kind !== 'open') return { kind }
            // The element and everything in it, open shadow roots included, relative to itself.
            const own = element.getBoundingClientRect()
            const all = [element]
            for (let i = 0; i < all.length; i++) all.push(...all[i].children, ...(all[i].shadowRoot?.children ?? []))
            // Boxes, and the text each draws, which may overflow them.
            const range = document.createRange()
            const rects = all
              .flatMap((each) => {
                range.selectNodeContents(each)
                return [each.getBoundingClientRect(), ...range.getClientRects()]
              })
              .filter((rect) => rect.width > 0 || rect.height > 0)
            if (rects.length === 0) return { kind }
            const left = Math.min(...rects.map((rect) => rect.left))
            const top = Math.min(...rects.map((rect) => rect.top))
            return {
              kind,
              ownWidth: own.width,
              ownHeight: own.height,
              dx: left - own.left,
              dy: top - own.top,
              width: Math.max(...rects.map((rect) => rect.right)) - left,
              height: Math.max(...rects.map((rect) => rect.bottom)) - top,
            }
          })
          if (reach.kind === 'gone') continue
          let box = await field.boundingBox()
          // An opaque field hides what it shows: with no box of its own (display: contents, say),
          // nor anything measurable inside, it may show it anywhere on the page.
          // Any marked field that cannot be measured (no box of its own, display: contents, say)
          // may still show its secret anywhere on the page.
          // Measured inside its frame, the field must match its size on the page: a frame scaled by a
          // transform cannot be mapped reliably, so the page is covered.
          const scaled =
            reach.kind === 'open' &&
            reach.width !== undefined &&
            box &&
            (Math.abs(box.width - reach.ownWidth) > Math.max(2, 0.02 * box.width) ||
              Math.abs(box.height - reach.ownHeight) > Math.max(2, 0.02 * box.height))
          if (!box || scaled || reach.kind === 'closed' || (reach.kind === 'open' && reach.width === undefined)) {
            // What it hides can be anywhere on the page: cover all of it.
            box = await p.evaluate(() => ({ x: 0, y: 0, width: window.innerWidth, height: window.innerHeight }))
          } else if (reach.kind === 'open' && box) {
            box = { x: box.x + reach.dx, y: box.y + reach.dy, width: reach.width, height: reach.height }
          }
          // A secret to cover on a page whose place in the window is unknown: no frame can be kept.
          if (!origin.known) throw new Error('The page sits in the window in a way that cannot be told.')
          const name = await field.evaluate((input) => {
            // Its own attribute: marking it again (which sets data-tuttofare-secret) must not
            // change it, or its moves between samples could not be followed.
            input.dataset.tuttofareCover ||= Math.random().toString(36).slice(2)
            return input.dataset.tuttofareCover
          })
          boxes.push({
            id: `${index}:${name}`,
            x: Math.round(origin.left + box.x * origin.scale),
            y: Math.round(origin.top + box.y * origin.scale),
            width: Math.round(box.width * origin.scale),
            height: Math.round(box.height * origin.scale),
          })
        }
      }
    }
    return {
      text: '',
      rects: boxes,
      pastedAt: Math.max(pastedAt, lastPastedAt),
      opaqueKeyAt: lastOpaqueKeyAt,
      navigatedAt: lastNavigatedAt,
      frameChangedAt: lastFrameChangedAt,
    }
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

/** Whether the browser daemon runs: without it, no browser is open and no page can hold a secret. */
function browserOpen() {
  try {
    const pid = Number(readFileSync(PIDFILE, 'utf8'))
    const command = readFileSync(`/proc/${pid}/cmdline`, 'utf8')
    return Boolean(pid) && command.includes('drive.mjs') && command.includes('--daemon')
  } catch {
    return false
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

/** Asks a running daemon, never starting one (and Chromium with it); `null` when there is none. */
async function askDaemon(action, params) {
  try {
    const answer = await Promise.race([ask(JSON.stringify({ action, params })), sleepFor(800).then(() => null)])
    return answer ? JSON.parse(answer) : null
  } catch {
    return null
  }
}

const sleepFor = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

const teach = makeRecorder({ run, capture, screenSize, askDaemon, browserOpen, maxWidth: MAX_WIDTH })

async function main() {
  if (process.argv[2] === '--daemon') return serve()
  if (process.argv[2] === '--recorder') return teach.recorder()
  const body = process.argv[2] ?? ''
  let request
  try {
    request = JSON.parse(body)
  } catch {
    process.stdout.write(JSON.stringify({ ok: false, error: 'Usage: tuttofare-drive \'{"action": ..., "params": {...}}\'' }))
    return undefined
  }
  const local = desktop[request?.action] ?? teach.actions[request?.action]
  if (!local) return process.stdout.write(await viaDaemon(body))
  try {
    process.stdout.write(JSON.stringify({ ok: true, ...(await local(request.params ?? {})) }))
  } catch (error) {
    process.stdout.write(JSON.stringify({ ok: false, error: String(error?.message ?? error) }))
  }
  return undefined
}

await main()
