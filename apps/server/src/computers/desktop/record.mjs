// Teach: records what a person does on the screen while showing the agent a task, as a log of
// clicks, keys and windows plus frames from just before each click, Enter or window change.
// tuttofare-drive runs the recorder as its own process (`--recorder`); the record_* actions
// start, renew, pause, feed protected text through and stop it, each for one recording by its id.
//
// Secrets: nothing typed through record_protected, and nothing typed into a password, one-time-code
// or card field of the agent's Chromium, reaches the log. Such fields are marked in the page, and
// each frame kept afterwards covers every marked field where it is at that moment; a frame is left
// out when that cannot be told, and from a secret typed outside our Chromium on, no frame is kept.
// When it is unsure whether a field holds a secret, the recorder treats it as one.
//
// The recorder lives only while Tuttofare renews its lease (record_lease): if Tuttofare restarts or
// loses touch, it throws the recording away and exits by itself.
import { spawn } from 'node:child_process'
import { appendFileSync, copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { createInterface } from 'node:readline'
import { setTimeout as sleep } from 'node:timers/promises'

const DIR = '/tmp/tuttofare-teach'
const FRAMES = '/dev/shm/tuttofare-teach-frames'
const KEPT = `${DIR}/kept`
const PIDFILE = `${DIR}/recorder.pid`
const IDFILE = `${DIR}/id`
const LEASE = `${DIR}/lease`
/** Written once the recorder reads input and has frames: from then on nothing done is lost. */
const READY = `${DIR}/ready`
/** How long record_start waits for the recorder to be ready. */
const READY_WAIT_MS = 15_000
const PAUSED = `${DIR}/paused`
const PROTECTED = `${DIR}/protected`
const EVENTS = `${DIR}/events.json`
/** When the last pause or protected typing ended, in epoch milliseconds: frames from before are never kept. */
const PRIVATE_UNTIL = `${DIR}/private-until`
/** One line per protected text: when, and whether its field was marked in our Chromium. */
const PROTECTIONS = `${DIR}/protections`
/** Lets one record_* action run at a time; outside DIR, which actions clear. */
const LOCK = '/tmp/tuttofare-teach.lock'
/**
 * The newest recording id started or discarded (ids grow with time): a command for an older one,
 * arriving late, never touches a newer one. Outside DIR, which actions clear.
 */
const NEWEST = '/tmp/tuttofare-teach.newest'
/** How often the place of marked secret fields is sampled while there are any. */
const SAMPLE_MS = 250
/** How long a frame may have been captured before its file was written. */
const CAPTURE_MS = 600
/** How long a kept frame waits for a sample of marked fields taken after it. */
const SAMPLE_WAIT_MS = 2_000
/** How long an action waits for another to finish. */
const LOCK_WAIT_MS = 60_000
/** Frames older than this are dropped unless kept. */
const RING_MS = 8_000
/** The most frames sent to the agent. */
const MAX_FRAMES = 30
/** How long the recorder lives without a renewal of its lease. */
const LEASE_MS = 90_000
/** How long the end of a recording waits for fields still being checked for secrets. */
const SETTLE_MS = 3_000
/** How long after a pause or protected typing frames may still show it: ffmpeg stamps them late. */
const PRIVATE_MARGIN_MS = 1_000
/** How long before the recorder saw a run's first key the page may have seen it. */
const KEY_SLACK_MS = 1_500
/** Pixels around a secret field that are blacked out too. */
const MARGIN = 8

/** X keysym names of printable keys that are not themselves the character. */
const CHARACTERS = {
  space: ' ', exclam: '!', quotedbl: '"', numbersign: '#', dollar: '$', percent: '%', ampersand: '&',
  apostrophe: "'", parenleft: '(', parenright: ')', asterisk: '*', plus: '+', comma: ',', minus: '-',
  period: '.', slash: '/', colon: ':', semicolon: ';', less: '<', equal: '=', greater: '>', question: '?',
  at: '@', bracketleft: '[', backslash: '\\', bracketright: ']', asciicircum: '^', underscore: '_',
  grave: '`', braceleft: '{', bar: '|', braceright: '}', asciitilde: '~',
}

/** Keys that never type anything; any other key, without Control or Alt, may (a keypad, é, ß). */
const NOT_TEXT = /^(Return|KP_Enter|Tab|ISO_Left_Tab|Escape|BackSpace|Delete|Insert|Home|End|Prior|Next|Page_Up|Page_Down|Left|Right|Up|Down|F\d+|Print|Pause|Scroll_Lock|Num_Lock|Menu|Cancel|Help|XF86\w*)$/
/** Keypad keys that type a character with Num Lock on. */
const KEYPAD = {
  KP_0: '0', KP_1: '1', KP_2: '2', KP_3: '3', KP_4: '4', KP_5: '5', KP_6: '6', KP_7: '7', KP_8: '8', KP_9: '9',
  KP_Decimal: '.', KP_Separator: ',', KP_Add: '+', KP_Subtract: '-', KP_Multiply: '*', KP_Divide: '/', KP_Equal: '=',
}

const clock = (ms) => {
  const seconds = Math.floor(ms / 1000)
  return `${String(Math.floor(seconds / 60)).padStart(2, '0')}:${String(seconds % 60).padStart(2, '0')}`
}

const clear = () => {
  rmSync(DIR, { recursive: true, force: true })
  rmSync(FRAMES, { recursive: true, force: true })
}

const readText = (path) => {
  try {
    return readFileSync(path, 'utf8')
  } catch {
    return null
  }
}

export function makeRecorder({ run, capture, screenSize, askDaemon, browserOpen, maxWidth }) {
  /** The title of the window in front, or '' when there is none. */
  const activeTitle = async () => {
    try {
      const { stdout } = await run('xdotool', ['getactivewindow', 'getwindowname'])
      return stdout.trim()
    } catch {
      return ''
    }
  }
  const inChromium = (title) => title.endsWith(' - Chromium')

  /** The recorder process: frames, input and windows until SIGTERM, then the log to EVENTS. */
  async function recorder() {
    const started = Date.now()
    const ownId = readText(IDFILE)
    const { width, height } = await screenSize()
    const scale = width > maxWidth ? width / maxWidth : 1
    const shot = { width: Math.round(width / scale), height: Math.round(height / scale) }
    const events = []
    const kept = []
    let lastTitle = ''
    /** A secret field of our Chromium was marked: every kept frame covers the marked fields there. */
    let marked = false
    /** From this time on (recording time) frames may show a secret whose place is unknown: none are kept. */
    let blindFrom = Infinity
    const blind = (from) => {
      blindFrom = Math.min(blindFrom, from)
    }
    /** Checks of typed fields under way: frames wait for them, and so does the end. */
    const checks = new Set()
    /** Everything under way, checks and frames: the end waits for it. */
    const pending = new Set()
    const track = (set, promise) => {
      set.add(promise)
      void promise.finally(() => set.delete(promise))
      return promise
    }

    const paused = () => existsSync(PAUSED)
    const isProtected = () => existsSync(PROTECTED)

    const ffmpeg = spawn('ffmpeg', [
      '-loglevel', 'error', '-f', 'x11grab', '-framerate', '2', '-video_size', `${width}x${height}`,
      '-i', process.env.DISPLAY ?? ':0', '-vf', `scale=${shot.width}:${shot.height}`,
      '-q:v', '6', '-f', 'image2', `${FRAMES}/f-%07d.jpg`,
    ], { stdio: 'ignore' })
    const xinput = spawn('xinput', ['test-xi2', '--root'], { stdio: ['ignore', 'pipe', 'ignore'] })

    const frames = () =>
      readdirSync(FRAMES)
        .filter((name) => name.endsWith('.jpg'))
        .map((name) => ({ path: `${FRAMES}/${name}`, at: statSync(`${FRAMES}/${name}`).mtimeMs }))
        .sort((a, b) => a.at - b.at)

    /** Whether it is private time: paused, or typing protected text. */
    const isPrivate = () => paused() || isProtected()
    /** Frames captured up to this moment may show private time. */
    const privateUntil = () => Number(readText(PRIVATE_UNTIL) ?? 0) + PRIVATE_MARGIN_MS

    let watcher
    let prune
    const stopAll = () => {
      clearInterval(sampler)
      clearInterval(prune)
      clearInterval(watcher)
      xinput.kill()
      ffmpeg.kill()
    }
    prune = setInterval(() => {
      try {
        // Frames of private time are dropped as they come.
        const stale = isPrivate() ? Infinity : Date.now() - RING_MS
        for (const frame of frames()) if (frame.at < stale) rmSync(frame.path, { force: true })
        // Without renewals Tuttofare is gone: keep nothing.
        if (Date.now() - statSync(LEASE).mtimeMs > LEASE_MS) throw new Error('lease')
      } catch {
        stopAll()
        // Only this recording's files: a newer one may have taken the place.
        if (readText(IDFILE) === ownId) clear()
        process.exit(0)
      }
    }, 1000)

    const at = () => Date.now() - started
    const push = (event) => {
      events.push({ at: at(), ...event })
      return events.at(-1)
    }

    /** Protected text typed through record_protected: a marked field, or a secret of unknown place. */
    let protectionsRead = 0
    const readProtections = () => {
      const lines = (readText(PROTECTIONS) ?? '').split('\n').filter(Boolean)
      for (const line of lines.slice(protectionsRead)) {
        const entry = JSON.parse(line)
        if (entry.marked) marked = true
        else blind(entry.at - started)
      }
      protectionsRead = lines.length
    }

    /** Rects of the daemon's screen pixels in frame pixels, with a margin. */
    const toFrame = (rect) => ({
      x: Math.max(0, Math.floor(rect.x / scale) - MARGIN),
      y: Math.max(0, Math.floor(rect.y / scale) - MARGIN),
      width: Math.ceil(rect.width / scale) + 2 * MARGIN,
      height: Math.ceil(rect.height / scale) + 2 * MARGIN,
    })
    /**
     * Where the browser's secret fields were, sampled all along: `asked` to `answered` (epoch ms) is
     * when the answer held, `boxes` (with each field's `id`) null when it could not be told. With no
     * browser open there is nothing to cover.
     */
    const samples = []
    let sampling = null
    /** The last paste the pages reported (epoch ms). */
    let lastPaste = started
    const sample = () => {
      // Protected text marks fields from its own action: notice them before frames need them.
      readProtections()
      sampling ??= (async () => {
        const asked = Date.now()
        const open = browserOpen()
        const answer = open ? await askDaemon('browser_secret_boxes', {}) : { rects: [] }
        const boxes = Array.isArray(answer?.rects) ? answer.rects.map((rect) => ({ id: rect.id, ...toFrame(rect) })) : null
        // A secret went into a field whose value cannot be read, and a page or one of its frames
        // went on to another document since: the value may show anywhere, uncovered. No frame
        // from that key on is kept.
        if (answer?.opaqueKeyAt > started && answer.frameChangedAt >= answer.opaqueKeyAt) {
          blind(answer.opaqueKeyAt - started)
        }
        // A paste the pages saw, however it came: check where it went.
        if (answer?.pastedAt > lastPaste) {
          lastPaste = answer.pastedAt
          // The sample is not done before its paste is checked: frames waiting on it wait for that.
          await checkPaste(Math.max(0, answer.pastedAt - started))
        }
        samples.push({ asked, answered: Date.now(), boxes })
        while (samples.length > 0 && samples[0].answered < Date.now() - RING_MS) samples.shift()
      })().finally(() => {
        sampling = null
      })
      return sampling
    }
    const sampler = setInterval(() => void sample(), SAMPLE_MS)

    /** The smallest rect holding `a` and `b`: where a field was, and everywhere on its way between. */
    const hull = (a, b) => {
      const x = Math.min(a.x, b.x)
      const y = Math.min(a.y, b.y)
      return { x, y, width: Math.max(a.x + a.width, b.x + b.width) - x, height: Math.max(a.y + a.height, b.y + b.height) - y }
    }

    /**
     * What covers a frame written at `written` (epoch ms): every place a secret field had from a
     * sample before its capture to one after it, and the way each moved between two samples. Null
     * when the samples do not span it, or one failed.
     */
    const coversFor = async (written) => {
      const captured = written - CAPTURE_MS
      const deadline = Date.now() + SAMPLE_WAIT_MS
      while (!samples.some((each) => each.asked >= written) && Date.now() < deadline) {
        await sample()
        await sleep(SAMPLE_MS / 2)
      }
      const before = samples.filter((each) => each.answered <= captured).at(-1)
      const after = samples.find((each) => each.asked >= written)
      if (!before || !after || captured - before.answered > 4 * SAMPLE_MS) return null
      const span = samples.filter((each) => each.asked >= before.asked && each.asked <= after.asked)
      if (span.some((each) => each.boxes === null)) return null
      const covers = span.flatMap((each) => each.boxes)
      for (const [i, each] of span.slice(1).entries()) {
        for (const box of each.boxes) {
          const earlier = span[i].boxes.find((other) => other.id === box.id)
          if (earlier) covers.push(hull(earlier, box))
        }
      }
      return covers.map(({ x, y, width, height }) => ({ x, y, width, height }))
    }

    /**
     * Keeps the newest frame from before now for `event`, never one from private time. Once the
     * checks of typing so far are done, the marked secret fields are covered wherever they were
     * around the frame's capture, or the frame is left out when that cannot be told.
     */
    const keep = (event, reason) => {
      if (isPrivate()) return
      const now = Date.now()
      const since = privateUntil()
      const frame = frames().filter((each) => each.at <= now && each.at > since).at(-1)
      if (!frame) return
      const path = `${KEPT}/k-${String(kept.length).padStart(4, '0')}.jpg`
      copyFileSync(frame.path, path)
      const entry = { path, at: event.at, reason, x: event.x, y: event.y }
      kept.push(entry)
      event.frame = kept.length
      track(
        pending,
        (async () => {
          await Promise.allSettled([...checks])
          readProtections()
          const rects = await coversFor(frame.at)
          if (rects === null) entry.withheld = true
          else entry.covers = rects
        })(),
      )
    }

    /**
     * The field typing or a paste in the window `title` goes to, from our Chromium: `secret`,
     * `marked`, `id`, and `movedAt` (when the page last moved its focus). Null when it cannot be
     * told: outside our Chromium, or the check failed. A secret field is marked in the page.
     */
    const inspect = async (title) => {
      const answer = inChromium(title) ? await askDaemon('browser_focused_field', {}) : null
      const field = answer?.field
      if (!field) return null
      if (field.secret && field.marked) marked = true
      return field
    }

    /**
     * Whether what went into the window `title` from `from` (recording time) on could be a
     * secret: no field could be told, or a secret one that is not marked. Frames from `from` on are
     * then withheld.
     */
    const unsafe = (field, from) => {
      if (!field || (field.secret && !field.marked)) {
        blind(from)
        return true
      }
      return field.secret
    }

    /** Checks where a paste at `from` went (a keyboard shortcut, the middle button, a menu). */
    const checkPaste = (from) =>
      track(
        pending,
        track(
          checks,
          (async () => {
            const title = await activeTitle()
            const field = await inspect(title)
            // A page that moved the focus after the paste spread it over fields of its own (one box
            // per digit, say): they cannot all be told, so no frame from the paste on is kept.
            unsafe(field, from)
            // The page moved the focus, or went to another page, since the paste: where it went
            // cannot be told any more.
            const pastedAt = started + from - 50
            if (field && (field.movedAt >= pastedAt || field.navigatedAt >= pastedAt)) blind(from)
          })(),
        ),
      )

    /**
     * Checks the field of a typing run, again after each key (a page may move the focus on by
     * itself, as one-time-code boxes do). The run stays secret unless every check found the same
     * plain field, the focus never moved meanwhile, and no key or click could have moved it.
     */
    const checkRun = (typed, focusBefore) => {
      if (typed.checking) {
        typed.again = true
        return
      }
      typed.checking = true
      track(
        pending,
        track(
          checks,
          (async () => {
            do {
              typed.again = false
              // Private time begun (or begun and ended) during this check: what it saw may be of
              // that time, and the field the keys went into cannot be told. The run stays secret,
              // with no window, and no frame from its start on is kept.
              const before = privateUntil()
              const title = await activeTitle()
              const field = await inspect(title)
              if (isPrivate() || privateUntil() !== before) {
                blind(typed.at)
                typed.clean = false
                typed.secret = true
                typed.checked = true
                typed.text = ''
                continue
              }
              typed.window ||= title
              const startedAt = started + typed.at
              // A key of this run the page saw land in a secret field (and marked), even if the
              // focus moved on before this check.
              const secretKey = field !== null && field.secretKeyAt >= startedAt - KEY_SLACK_MS
              if (secretKey) marked = true
              // A key of this run went into a field whose value cannot be read, and the page went
              // on to another: the value may show anywhere there, uncovered.
              if (field !== null && field.opaqueKeyAt >= startedAt - KEY_SLACK_MS && field.frameChangedAt >= field.opaqueKeyAt) {
                blind(typed.at)
              }
              // The frame the keys went into went to another document (or away) between the run's
              // first key and its first check: the field they went into cannot be told.
              const navigated = typed.field === undefined && field !== null && field.keyFrameChangedAt > startedAt - 100
              const moved =
                navigated ||
                focusMoves !== focusBefore ||
                (field !== null && (field.movedAt > startedAt || (typed.field !== undefined && field.id !== typed.field)))
              if (moved) blind(typed.at)
              const secret = unsafe(field, typed.at) || moved || secretKey
              typed.field ??= field?.id
              typed.clean = (typed.clean ?? true) && !secret
              typed.secret = !typed.clean
              typed.checked = true
              if (typed.secret) typed.text = ''
            } while (typed.again)
            typed.checking = false
          })(),
        ),
      )
    }

    // Window changes (a page loaded, another program came forward) get a frame of their own.
    watcher = setInterval(async () => {
      if (isPrivate()) return
      // Private time that ends also moves PRIVATE_UNTIL: a pause begun and ended during the waits
      // below shows that way.
      const before = privateUntil()
      const touched = () => isPrivate() || privateUntil() !== before
      const title = await activeTitle()
      // Paused (or typing protected text) meanwhile: nothing of it is logged, and the window is
      // noticed again once it ends.
      if (!title || title === lastTitle || touched()) return
      lastTitle = title
      await sleep(600)
      if (touched()) {
        lastTitle = ''
        return
      }
      keep(push({ kind: 'window', title }), 'window')
    }, 700)

    // Keycodes to keysym names, without and with Shift.
    const keymap = new Map()
    const { stdout: table } = await run('xmodmap', ['-pke'])
    for (const line of table.split('\n')) {
      const match = /^keycode\s+(\d+)\s*=\s*(\S+)?\s*(\S+)?/.exec(line)
      if (match) keymap.set(Number(match[1]), [match[2], match[3] ?? match[2]])
    }

    let pausedBefore = false
    let typing = null
    /** Counts what may move the keyboard focus (keys other than characters, clicks). */
    let focusMoves = 0
    const handleKey = async (keycode, modifiers) => {
      if (isProtected()) {
        // record_protected registers where the text went; the log only says it was typed.
        if (events.at(-1)?.kind !== 'protected') push({ kind: 'protected' })
        typing = null
        return
      }
      const [plain, shifted] = keymap.get(keycode) ?? []
      const shift = (modifiers & 0x1) !== 0
      const name = (shift ? shifted : plain) ?? plain
      if (!name || /^(Shift|Control|Alt|Meta|Super|Caps_Lock|ISO_Level3)/.test(name)) return
      const combo = [modifiers & 0x4 ? 'Control' : '', modifiers & 0x8 ? 'Alt' : ''].filter(Boolean)
      // A key that may type something, but not as a letter we can spell (a keypad key with Num Lock
      // off, an accented letter), counts as typing all the same, so its field is checked.
      const character = name.length === 1 ? name : (CHARACTERS[name] ?? KEYPAD[name] ?? (NOT_TEXT.test(name) ? undefined : '�'))
      if (character !== undefined && combo.length === 0) {
        if (!typing || events.at(-1) !== typing || at() - typing.at > 4000) {
          // A new run of typing, started at once so the keys that follow join it. Until its field
          // is known not to hold a secret, it counts as one.
          const typed = push({ kind: 'typed', text: '', window: '', secret: true, checked: false })
          typing = typed
          typing.focusBefore = focusMoves
        }
        if (!(typing.checked && typing.secret)) typing.text += character
        checkRun(typing, typing.focusBefore)
        return
      }
      if (name === 'BackSpace' && typing && events.at(-1) === typing) {
        typing.text = typing.text.slice(0, -1)
        return
      }
      typing = null
      focusMoves += 1
      const key = [...combo, ...(shift ? ['Shift'] : []), name].join('+')
      const pasted = /^(Control\+(Shift\+)?[vV]|Insert)$/.test(key) || (shift && name === 'Insert')
      if (pasted) checkPaste(at())
      const before = privateUntil()
      const window = await activeTitle()
      // Paused meanwhile: the key, pressed before, is logged without where it went.
      const event = push({ kind: 'key', key, window: isPrivate() || privateUntil() !== before ? '' : window })
      if (name === 'Return' || name === 'KP_Enter') keep(event, 'enter')
    }

    let scrolling = null
    /** The last click was a right one: a menu may be open, and the next click may paste. */
    let menuOpen = false
    const handleButton = async (button, x, y) => {
      typing = null
      focusMoves += 1
      const point = { x: Math.round(x / scale), y: Math.round(y / scale) }
      if (button >= 4 && button <= 7) {
        const direction = { 4: 'up', 5: 'down', 6: 'left', 7: 'right' }[button]
        if (scrolling && events.at(-1) === scrolling && scrolling.direction === direction) scrolling.times += 1
        else scrolling = push({ kind: 'scroll', direction, times: 1, ...point })
        return
      }
      // Private time begun (or begun and ended) while looking things up: nothing more is logged.
      const before = privateUntil()
      const touched = () => isPrivate() || privateUntil() !== before
      const title = await activeTitle()
      if (touched()) return
      const event = push({ kind: 'click', button: { 1: 'left', 2: 'middle', 3: 'right' }[button] ?? String(button), ...point, window: title })
      keep(event, 'click')
      // The middle button pastes; so may the click after a right one (a menu's Paste).
      if (button === 2 || (button === 1 && menuOpen)) {
        const from = event.at
        // Tracked from now: the end of the recording waits for it.
        track(pending, track(checks, sleep(300).then(() => checkPaste(from))))
      }
      menuOpen = button === 3
      if (inChromium(title)) {
        const found = await askDaemon('browser_element_at', { x, y })
        if (found?.text && !touched()) event.element = found.text
      }
    }

    // `xinput test-xi2 --root` prints one block per event; KeyPress and ButtonPress carry what we need.
    let block = null
    createInterface({ input: xinput.stdout }).on('line', (line) => {
      const start = /^EVENT type (\d+) /.exec(line)
      if (start) {
        block = { type: Number(start[1]) }
        return
      }
      if (!block) return
      const detail = /^\s+detail: (\d+)/.exec(line)
      if (detail) block.detail = Number(detail[1])
      const root = /^\s+root: ([\d.]+)\/([\d.]+)/.exec(line)
      if (root) [block.x, block.y] = [Number(root[1]), Number(root[2])]
      const modifiers = /^\s+modifiers:.*effective: (0x[0-9a-f]+|\d+)/.exec(line)
      if (modifiers) block.modifiers = Number(modifiers[1])
      if (!/^\s+windows:/.test(line)) return
      const done = block
      block = null
      const nowPaused = paused()
      if (nowPaused !== pausedBefore) {
        push({ kind: nowPaused ? 'paused' : 'resumed' })
        pausedBefore = nowPaused
      }
      if (nowPaused) return
      if (done.type === 2) void handleKey(done.detail, done.modifiers ?? 0)
      if (done.type === 4) void handleButton(done.detail, done.x, done.y)
    })

    // Ready once input is read and frames come: only then is the person told it records.
    void (async () => {
      const deadline = Date.now() + READY_WAIT_MS
      while (Date.now() < deadline) {
        if (xinput.pid && xinput.exitCode === null && frames().length > 0) {
          writeFileSync(READY, '')
          return
        }
        await sleep(100)
      }
    })()

    let finishing = false
    const finish = async () => {
      if (finishing) return
      finishing = true
      stopAll()
      // Checks, samples and frames still under way settle first, and so does whatever they start
      // meanwhile (a sample may find a paste to check). If anything is still under way at the
      // deadline, no frame is kept.
      const deadline = Date.now() + SETTLE_MS
      const busy = () => [...pending, ...(sampling ? [sampling] : [])]
      while (busy().length > 0 && Date.now() < deadline) {
        await Promise.race([Promise.allSettled(busy()), sleep(deadline - Date.now())])
      }
      const unsettled = busy().length > 0
      readProtections()
      for (const event of events) {
        if (event.kind !== 'typed') continue
        if (!event.checked) {
          event.secret = true
          blind(event.at)
        }
        if (event.secret) event.text = ''
        delete event.checked
      }
      for (const frame of kept) {
        if (unsettled || frame.at >= blindFrom || !frame.covers) frame.withheld = true
      }
      writeFileSync(EVENTS, JSON.stringify({ events, kept, shot }))
      process.exit(0)
    }
    process.on('SIGTERM', () => void finish())
    process.on('SIGINT', () => void finish())
  }

  /** The log the agent reads: one line per event, with the frame it can look at. */
  function describe(events) {
    return events
      .map((event) => {
        const when = `[${clock(event.at)}]`
        const frame = event.frame ? ` [frame ${event.frame}]` : event.withheld ? ' [frame left out: it showed a secret]' : ''
        const where = event.window ? ` in "${event.window}"` : ''
        switch (event.kind) {
          case 'click':
            return `${when} ${event.button} click at (${event.x}, ${event.y})${where}${event.element ? ` on ${event.element}` : ''}${frame}`
          case 'typed':
            return `${when} typed ${event.secret ? '‹redacted›' : JSON.stringify(event.text)}${where}`
          case 'key':
            return `${when} pressed ${event.key}${where}${frame}`
          case 'scroll':
            return `${when} scrolled ${event.direction} ${event.times}× at (${event.x}, ${event.y})`
          case 'window':
            return `${when} the window in front became "${event.title}"${frame}`
          case 'protected':
            return `${when} typed ‹protected›`
          case 'paused':
            return `${when} (recording paused)`
          case 'resumed':
            return `${when} (recording resumed)`
          default:
            return `${when} ${event.kind}`
        }
      })
      .join('\n')
  }

  /** At most MAX_FRAMES of `kept`: window changes first, the rest spread evenly, in order. */
  function choose(kept) {
    if (kept.length <= MAX_FRAMES) return kept
    const spread = (list, count) =>
      count <= 0 ? [] : list.length <= count ? list : Array.from({ length: count }, (_, i) => list[Math.floor((i * list.length) / count)])
    const windows = kept.filter((frame) => frame.reason === 'window')
    const chosen = new Set(spread(windows, MAX_FRAMES))
    const others = kept.filter((frame) => !chosen.has(frame))
    for (const frame of spread(others, MAX_FRAMES - chosen.size)) chosen.add(frame)
    return kept.filter((frame) => chosen.has(frame))
  }

  const running = () => {
    try {
      const pid = Number(readFileSync(PIDFILE, 'utf8'))
      return readFileSync(`/proc/${pid}/cmdline`, 'utf8').includes('--recorder') ? pid : null
    } catch {
      return null
    }
  }

  /** Stops the recorder, if one runs, without waiting for its log. */
  async function kill() {
    const pid = running()
    if (!pid) return
    // SIGTERM lets it stop its ffmpeg and xinput; SIGKILL only if it does not end.
    for (const signal of ['SIGTERM', 'SIGKILL']) {
      try {
        process.kill(pid, signal)
      } catch {
        return
      }
      for (let i = 0; i < 60 && running(); i++) await sleep(50)
      if (!running()) return
    }
  }

  const recordingId = () => readText(IDFILE)
  /** The recording `id` is the one running; otherwise the answer says it is over (`gone`). */
  const mine = (id) => typeof id === 'string' && id !== '' && recordingId() === id && running() !== null
  const gone = () => ({ ok: false, gone: true, error: 'That recording is over.' })

  /**
   * Runs `work` alone: each record_* action runs in its own helper process, so they take turns
   * through a lock directory, which a process that died holding it does not keep.
   */
  async function locked(work) {
    const deadline = Date.now() + LOCK_WAIT_MS
    for (;;) {
      try {
        mkdirSync(LOCK)
        writeFileSync(`${LOCK}/pid`, String(process.pid))
        break
      } catch {
        const holder = Number(readText(`${LOCK}/pid`))
        if (holder && !existsSync(`/proc/${holder}`)) rmSync(LOCK, { recursive: true, force: true })
        else if (Date.now() > deadline) throw new Error('The recorder is busy. Try again.')
        else await sleep(50)
      }
    }
    try {
      return await work()
    } finally {
      rmSync(LOCK, { recursive: true, force: true })
    }
  }

  const actions = {
    /** Starts recording `id`; one left over from before is thrown away. */
    async record_start({ id }) {
      if (typeof id !== 'string' || !/^[\w-]{1,64}$/.test(id)) throw new Error('Give the recording an id.')
      return locked(async () => {
        // A start that arrives after a newer recording started, or after its own discard, is stale.
        const newest = readText(NEWEST)
        if (newest !== null && id <= newest) return gone()
        writeFileSync(NEWEST, id)
        await kill()
        clear()
        mkdirSync(KEPT, { recursive: true })
        mkdirSync(FRAMES, { recursive: true })
        writeFileSync(IDFILE, id)
        writeFileSync(LEASE, '')
        const child = spawn(process.execPath, [process.argv[1], '--recorder'], { detached: true, stdio: 'ignore' })
        writeFileSync(PIDFILE, String(child.pid))
        child.unref()
        // Answer only once it records: what the person does before would be lost.
        const deadline = Date.now() + READY_WAIT_MS
        while (!existsSync(READY)) {
          if (Date.now() > deadline || running() === null) {
            await kill()
            clear()
            throw new Error('The recorder did not start. Try again.')
          }
          await sleep(100)
        }
        return { text: 'Recording.' }
      })
    },
    /** Keeps recording `id` alive. */
    async record_lease({ id }) {
      return locked(async () => {
        if (!mine(id)) return gone()
        writeFileSync(LEASE, '')
        return { text: 'Renewed.' }
      })
    },
    async record_pause({ id, paused = true }) {
      return locked(async () => {
        if (!mine(id)) return gone()
        writeFileSync(LEASE, '')
        if (paused) writeFileSync(PAUSED, '')
        else {
          writeFileSync(PRIVATE_UNTIL, String(Date.now()))
          rmSync(PAUSED, { force: true })
        }
        return { text: paused ? 'Paused.' : 'Recording again.' }
      })
    },
    /**
     * Types `text` into the screen without it reaching the recording. The field it goes to is
     * marked as secret in our Chromium, so frames cover it; anywhere else, no frame is kept after.
     */
    async record_protected({ id, text }) {
      if (typeof text !== 'string' || text === '') throw new Error('Give the text to type.')
      return locked(async () => {
        if (!mine(id)) return gone()
        writeFileSync(LEASE, '')
        writeFileSync(PROTECTED, '')
        try {
          const startedAt = Date.now()
          const title = await activeTitle()
          const before = inChromium(title) ? (await askDaemon('browser_focused_field', { protect: true }))?.field : undefined
          await run('xdotool', ['type', '--delay', '8', '--', text])
          // The recorder reads keys a moment after they land.
          await sleep(400)
          // A page that moved the focus on meanwhile (one box per digit) got the text in fields not
          // marked: then no frame from here on is kept.
          const after = before ? (await askDaemon('browser_focused_field', { protect: true }))?.field : undefined
          const stayed = Boolean(before?.marked && after?.marked && after.id === before.id && !(after.movedAt > startedAt))
          appendFileSync(PROTECTIONS, `${JSON.stringify({ at: startedAt, marked: stayed })}\n`)
        } finally {
          writeFileSync(PRIVATE_UNTIL, String(Date.now()))
          rmSync(PROTECTED, { force: true })
        }
        return { text: 'Typed, unrecorded.' }
      })
    },
    /** Ends recording `id`: the log and the chosen frames, then nothing is left in the box. */
    async record_stop({ id }) {
      return locked(async () => {
        if (!mine(id)) return gone()
        process.kill(running(), 'SIGTERM')
        for (let i = 0; i < 80 && running(); i++) await sleep(100)
        const saved = readText(EVENTS)
        if (!saved) {
          await kill()
          clear()
          return gone()
        }
        const { events, kept } = JSON.parse(saved)
        const shown = kept.filter((frame) => !frame.withheld)
        const chosen = choose(shown)
        const numbers = new Map(chosen.map((frame, i) => [frame.path, i + 1]))
        // Frames are numbered as sent; events whose frame was left out lose the reference.
        for (const event of events) {
          const frame = event.frame ? kept[event.frame - 1] : undefined
          event.withheld = frame?.withheld === true
          event.frame = frame ? numbers.get(frame.path) : undefined
        }
        const images = []
        for (const frame of chosen) {
          // Secret fields are blacked out; clicks get a red box where they landed.
          const filters = (frame.covers ?? []).map((rect) => `drawbox=x=${rect.x}:y=${rect.y}:w=${rect.width}:h=${rect.height}:color=black:t=fill`)
          if (frame.reason === 'click' && Number.isFinite(frame.x)) {
            filters.push(`drawbox=x=${frame.x - 14}:y=${frame.y - 14}:w=28:h=28:color=red@0.9:t=3`)
          }
          const filter = filters.length > 0 ? ['-vf', filters.join(',')] : []
          const jpeg = await capture('ffmpeg', ['-loglevel', 'error', '-i', frame.path, ...filter, '-q:v', '5', '-f', 'image2pipe', '-vcodec', 'mjpeg', '-'])
          images.push({ data: jpeg.toString('base64'), mime: 'image/jpeg' })
        }
        clear()
        return { text: describe(events), frames: images }
      })
    },
    /** Ends recording `id` and keeps nothing of it. Another recording is left alone. */
    async record_discard({ id }) {
      return locked(async () => {
        if (typeof id === 'string' && id > (readText(NEWEST) ?? '')) writeFileSync(NEWEST, id)
        const current = recordingId()
        if (current !== null && current !== id) return { text: 'Not this recording.' }
        await kill()
        clear()
        return { text: 'Discarded.' }
      })
    },
  }

  return { recorder, actions }
}
