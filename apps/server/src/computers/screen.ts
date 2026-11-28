// Written by Tuttofare to <home>/.pi/agent/extensions/tuttofare-screen.ts on every start of an agent
// whose computer has a screen; edits are overwritten. Tools to drive that screen: a browser that
// works from the page's accessibility snapshot, and the whole desktop by screenshots and
// coordinates. Each call travels to Tuttofare as an `editor` dialog titled "tuttofare:tool"
// (apps/server/src/agents/tools.rs), which waits while a person has control of the screen, then
// runs the action in the box with `tuttofare-drive`.
import type { ExtensionAPI } from '@earendil-works/pi-coding-agent'
import { type Static, type TObject, Type } from 'typebox'

const CALL_TITLE = 'tuttofare:tool'
/** Set by Tuttofare: whether the agent's model can see images. Without it, no screenshot tools. */
const SEES_IMAGES = process.env.TUTTOFARE_SCREEN_IMAGES === '1'

interface DialogContext {
  ui: { editor(title: string, prefill?: string): Promise<string | undefined> }
}

interface ScreenResult {
  text: string
  image?: { data: string; mime: string; width: number; height: number }
}

async function act(ctx: DialogContext, signal: AbortSignal | undefined, params: unknown): Promise<ScreenResult> {
  // The dialog cannot be cancelled, so stop waiting for it on an abort. Tuttofare drops the
  // action when the run ends before it gets to it.
  let stop = () => {}
  const aborted = new Promise<never>((_resolve, reject) => {
    stop = () => reject(new Error('Stopped.'))
    if (signal?.aborted) stop()
    else signal?.addEventListener('abort', stop, { once: true })
  })
  let reply: string | undefined
  try {
    reply = await Promise.race([ctx.ui.editor(CALL_TITLE, JSON.stringify({ tool: 'screen', params })), aborted])
  } finally {
    // The signal outlives this call (one per run): leave no listener behind on it.
    signal?.removeEventListener('abort', stop)
  }
  if (!reply) throw new Error('Tuttofare did not answer. Try again later.')
  const answer = JSON.parse(reply) as { ok: true; result: ScreenResult } | { ok: false; error: string }
  if (!answer.ok) throw new Error(answer.error)
  return answer.result
}

const ref = Type.String({ description: 'The ref of an element in the latest snapshot, such as e12' })
const button = Type.Optional(
  Type.Union([Type.Literal('left'), Type.Literal('middle'), Type.Literal('right')], { description: 'Defaults to left' }),
)
const coordinate = (description: string) => Type.Number({ description: `${description}, in screenshot pixels` })

export default function tuttofareScreen(pi: ExtensionAPI) {
  function tool<P extends TObject>(spec: {
    name: string
    label: string
    description: string
    promptGuidelines?: string[]
    parameters: P
  }) {
    pi.registerTool({
      ...spec,
      async execute(_toolCallId, params: Static<P>, signal, _onUpdate, ctx) {
        // The tool's own arguments stay apart from its name: `browser_tabs` has an `action` too.
        const result = await act(ctx, signal, { action: spec.name, args: params })
        const content: ({ type: 'text'; text: string } | { type: 'image'; data: string; mimeType: string })[] = [
          { type: 'text', text: result.text },
        ]
        if (result.image) content.push({ type: 'image', data: result.image.data, mimeType: result.image.mime })
        return { content, details: { text: result.text, image: result.image ? { width: result.image.width, height: result.image.height } : null } }
      },
    })
  }

  tool({
    name: 'browser_navigate',
    label: 'Open a page',
    description:
      'Open a URL in the browser on your computer\'s screen (Chromium, visible on the desktop and signed in as you left it) and return the page\'s accessibility snapshot. Elements in it carry refs like [ref=e12] for the other browser tools.',
    promptGuidelines: [
      'Prefer the browser tools for web pages: they read the page as text and act on elements by ref. Snapshot again when a ref is no longer found.',
      'A person may be in control of your screen: the screen tools then wait until they hand it back. Never type passwords or codes you were not given; use request_takeover for sign-ins.',
    ],
    parameters: Type.Object({ url: Type.String({ description: 'An http or https URL' }) }),
  })
  tool({
    name: 'browser_snapshot',
    label: 'Read the page',
    description:
      'Return the accessibility snapshot of the current browser tab, with refs for the other browser tools. It covers the whole page, scrolled into view or not; a long one comes in parts, read on with `from`.',
    parameters: Type.Object({
      from: Type.Optional(Type.Integer({ minimum: 0, description: 'The line to start at, as the previous part says' })),
    }),
  })
  tool({
    name: 'browser_click',
    label: 'Click on the page',
    description: 'Click an element of the current page by its ref. Returns what changed on the page.',
    parameters: Type.Object({ ref, button, double: Type.Optional(Type.Boolean({ description: 'Double-click' })) }),
  })
  tool({
    name: 'browser_type',
    label: 'Type on the page',
    description: 'Fill a text field of the current page, found by its ref, replacing what it holds. Returns what changed.',
    parameters: Type.Object({
      ref,
      text: Type.String(),
      submit: Type.Optional(Type.Boolean({ description: 'Press Enter afterwards' })),
    }),
  })
  tool({
    name: 'browser_press',
    label: 'Press a key',
    description: 'Press a key or combination in the browser, such as Enter, Escape, Tab or Control+A.',
    parameters: Type.Object({ key: Type.String() }),
  })
  tool({
    name: 'browser_select',
    label: 'Choose an option',
    description: 'Choose options of a <select> on the page by value or label.',
    parameters: Type.Object({ ref, values: Type.Array(Type.String()) }),
  })
  tool({
    name: 'browser_scroll',
    label: 'Scroll the page',
    description: 'Scroll an element into view by its ref, or scroll the page up or down by an amount of pixels.',
    parameters: Type.Object({
      ref: Type.Optional(ref),
      direction: Type.Optional(Type.Union([Type.Literal('up'), Type.Literal('down')])),
      amount: Type.Optional(Type.Number({ description: 'Pixels; defaults to 600' })),
    }),
  })
  tool({
    name: 'browser_tabs',
    label: 'Browser tabs',
    description: 'List, open, switch to or close browser tabs. Tabs are numbered from 0.',
    parameters: Type.Object({
      action: Type.Union([Type.Literal('list'), Type.Literal('open'), Type.Literal('switch'), Type.Literal('close')]),
      index: Type.Optional(Type.Integer({ description: 'The tab to switch to or close' })),
      url: Type.Optional(Type.String({ description: 'For open: the page to load' })),
    }),
  })
  tool({
    name: 'browser_wait',
    label: 'Wait on the page',
    description: 'Wait until some text appears on the page, or for a number of seconds (at most 30). Returns what changed.',
    parameters: Type.Object({
      text: Type.Optional(Type.String()),
      seconds: Type.Optional(Type.Number({ description: 'How long to wait at most; defaults to 5' })),
    }),
  })

  tool({
    name: 'browser_dialog',
    label: 'Answer a dialog',
    description:
      'Answer the JavaScript dialog (alert, confirm or prompt) the page opened: accept it, with text for a prompt, or dismiss it. The page waits until it is answered.',
    parameters: Type.Object({
      accept: Type.Optional(Type.Boolean({ description: 'Accept (OK) or dismiss (Cancel); defaults to accept' })),
      text: Type.Optional(Type.String({ description: 'For a prompt: the text to answer with' })),
    }),
  })

  if (!SEES_IMAGES) return

  tool({
    name: 'browser_screenshot',
    label: 'Screenshot the page',
    description: 'A screenshot of the current browser tab, for what the snapshot does not show (images, layout, canvases).',
    parameters: Type.Object({}),
  })
  tool({
    name: 'desktop_screenshot',
    label: 'Look at the screen',
    description:
      'A screenshot of your computer\'s whole screen, at most 1280 pixels wide. The desktop tools take coordinates in this screenshot\'s pixels. Use them for what the browser tools cannot reach: other programs, dialogs, file pickers.',
    promptGuidelines: ['Take a desktop_screenshot before using coordinates, and again after acting to check the result.'],
    parameters: Type.Object({}),
  })
  tool({
    name: 'desktop_click',
    label: 'Click on the screen',
    description: 'Click at a point of the screen, in the pixels of your latest desktop_screenshot.',
    parameters: Type.Object({
      x: coordinate('From the left'),
      y: coordinate('From the top'),
      button,
      double: Type.Optional(Type.Boolean({ description: 'Double-click' })),
    }),
  })
  tool({
    name: 'desktop_type',
    label: 'Type on the screen',
    description: 'Type text into whatever has the keyboard focus on the screen.',
    parameters: Type.Object({ text: Type.String() }),
  })
  tool({
    name: 'desktop_key',
    label: 'Press keys on the screen',
    description: 'Press keys or combinations on the screen, such as Return, Escape, ctrl+l or alt+Tab. Separate several with spaces.',
    parameters: Type.Object({ keys: Type.String() }),
  })
  tool({
    name: 'desktop_scroll',
    label: 'Scroll on the screen',
    description: 'Scroll the mouse wheel at a point of the screen.',
    parameters: Type.Object({
      x: coordinate('From the left'),
      y: coordinate('From the top'),
      direction: Type.Optional(
        Type.Union([Type.Literal('up'), Type.Literal('down'), Type.Literal('left'), Type.Literal('right')]),
      ),
      amount: Type.Optional(Type.Integer({ description: 'Wheel steps; defaults to 3' })),
    }),
  })
  tool({
    name: 'desktop_drag',
    label: 'Drag on the screen',
    description: 'Press the left button at one point of the screen, move to another and let go.',
    parameters: Type.Object({
      from_x: coordinate('Start, from the left'),
      from_y: coordinate('Start, from the top'),
      to_x: coordinate('End, from the left'),
      to_y: coordinate('End, from the top'),
    }),
  })
}
