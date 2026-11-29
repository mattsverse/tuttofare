import { createFileRoute, Link } from '@tanstack/react-router'
import {
  ArrowRightIcon,
  BoxIcon,
  DatabaseIcon,
  FileJsonIcon,
  KeyRoundIcon,
  MessageCircleQuestionIcon,
  UsersIcon,
} from 'lucide-react'
import type { ReactNode } from 'react'
import { AppMockup } from '@/components/mockups/AppMockup'
import {
  ComputerMockup,
  ConnectorsMockup,
  ModelsMockup,
  SubagentsMockup,
  TriggersMockup,
} from '@/components/mockups/FeatureMockups'
import { CopyCommand } from '@/components/CopyCommand'
import { absolute, pageHead } from '@/seo'
import { site } from '@/site'

export const Route = createFileRoute('/')({
  head: () => {
    const head = pageHead({
      title: `${site.name}: ${site.tagline}`,
      description: site.description,
      path: '/',
      type: 'website',
    })
    const app = {
      '@context': 'https://schema.org',
      '@type': 'SoftwareApplication',
      name: site.name,
      description: site.description,
      url: absolute('/'),
      applicationCategory: 'DeveloperApplication',
      operatingSystem: 'Linux, macOS',
      offers: { '@type': 'Offer', price: '0', priceCurrency: 'USD' },
      sameAs: [site.repo],
    }
    return { ...head, scripts: [{ type: 'application/ld+json', children: JSON.stringify(app) }] }
  },
  component: Home,
})

const dockerRun = `docker run -d --name tuttofare -p 8080:8080 \\
  -e TUTTOFARE_ORIGIN=http://localhost:8080 \\
  -v tuttofare:/data ${site.image}:latest`

function Home() {
  return (
    <main>
      <Hero />
      <section id="features" className="mx-auto max-w-6xl scroll-mt-20 px-4 py-20 sm:px-6 sm:py-28">
        <SectionIntro eyebrow="What an agent gets" title="Everything a colleague needs to work unattended">
          An agent in Tuttofare is a long-running process with its own files, history and tools. You give it a job
          and a model; it keeps going after you close the tab.
        </SectionIntro>
        <div className="mt-16 grid gap-24 sm:mt-20">
          <Feature
            title="A computer of its own, and you can watch it"
            body={
              <>
                Each agent can have a Linux box on Docker or{' '}
                <a href="https://boat.dev" className="underline underline-offset-4">
                  boat.dev
                </a>
                . It runs commands as root, reads and writes files, and opens a browser on a real desktop. Open the
                screen to watch, then press Take control to drive it yourself. Idle computers go to sleep after 15
                minutes and keep their files.
              </>
            }
            points={['Docker or boat.dev, chosen per space', 'Live desktop over VNC, view-only until you take control']}
            mockup={<ComputerMockup />}
          />
          <Feature
            flip
            title="Work starts on a schedule or a webhook"
            body={
              <>
                Schedules are cron in your time zone, like <Code>Mon-Fri 09:00 Europe/Rome</Code>. Webhooks give you a
                URL to paste into CI, monitoring or a form; the request body reaches the agent as its message. Runs
                missed while the server was down fire once when it comes back.
              </>
            }
            points={['Agents can create and edit their own schedules', 'Webhook URLs are shown once and stored hashed']}
            mockup={<TriggersMockup />}
          />
          <Feature
            title="Tools from any MCP server, without handing over keys"
            body={
              <>
                An owner adds a connector once for the space (API key header or OAuth sign-in) and members switch it
                on per agent. Agents call it through Tuttofare, which adds the credentials on the way out, so a
                prompt injection has no token to leak. Install common ones from the{' '}
                <a href={site.catalog} className="underline underline-offset-4">
                  shared catalog
                </a>
                .
              </>
            }
            points={['OAuth with PKCE, tokens refreshed for you', 'Turned on per agent, never all at once']}
            mockup={<ConnectorsMockup />}
          />
          <Feature
            flip
            title="Helpers for the long jobs"
            body={
              <>
                When a task would block it, an agent starts a sub-agent with its own brief. The helper shares the
                working directory and computer, reports back when it settles, and is cleaned up afterwards. Up to
                five run at once by default; you can raise it to 20 or switch it off.
              </>
            }
            points={['Results land in the parent’s conversation', 'Stopping an agent stops its helpers']}
            mockup={<SubagentsMockup />}
          />
          <Feature
            title="Your models, your endpoints"
            body={
              <>
                Pick from the API-key providers that{' '}
                <a href="https://github.com/earendil-works/pi" className="underline underline-offset-4">
                  pi
                </a>{' '}
                supports, such as Anthropic, OpenAI, Gemini, Mistral and OpenRouter, or point at any OpenAI-compatible
                server: vLLM, llama.cpp, Ollama or a gateway. Each agent picks its own model.
              </>
            }
            points={['Keys are stored encrypted, per space', 'Local endpoints work without a key']}
            mockup={<ModelsMockup />}
          />
        </div>
      </section>
      <Details />
      <Deploy />
    </main>
  )
}

function Hero() {
  return (
    <section className="relative overflow-hidden">
      <div
        aria-hidden
        className="pointer-events-none absolute inset-x-0 -top-40 -z-10 mx-auto h-[36rem] max-w-5xl rounded-full bg-brand-soft blur-3xl"
      />
      <div className="mx-auto max-w-6xl px-4 pt-16 sm:px-6 sm:pt-24">
        <div className="mx-auto max-w-3xl text-center">
          <h1 className="text-4xl leading-[1.08] font-semibold tracking-[-0.035em] text-balance sm:text-6xl">
            Give each agent a computer, a schedule and <span className="text-brand">a memory</span>
          </h1>
          <p className="mx-auto mt-6 max-w-2xl text-lg leading-8 text-pretty text-muted-foreground">
            Tuttofare runs long-lived AI agents on your own server. Each keeps its conversation across restarts, works
            on its own Linux box, wakes up on a cron schedule or a webhook, and asks you when it needs a decision.
          </p>
          <div className="mt-9 flex flex-wrap items-center justify-center gap-3">
            <Link
              to="/docs/$slug"
              params={{ slug: 'docker' }}
              className="inline-flex h-11 items-center gap-2 rounded-lg bg-primary px-5 font-medium text-primary-foreground shadow-sm transition-opacity hover:opacity-90"
            >
              Run it with Docker <ArrowRightIcon className="size-4" />
            </Link>
            <Link
              to="/docs"
              className="inline-flex h-11 items-center rounded-lg border bg-card px-5 font-medium shadow-xs transition-colors hover:bg-muted"
            >
              Read the docs
            </Link>
          </div>
        </div>
        <div className="relative mx-auto mt-16 max-w-5xl sm:mt-20">
          <AppMockup />
        </div>
      </div>
    </section>
  )
}

function SectionIntro({ eyebrow, title, children }: { eyebrow: string; title: string; children: ReactNode }) {
  return (
    <div className="max-w-2xl">
      <p className="text-sm font-medium text-brand">{eyebrow}</p>
      <h2 className="mt-3 text-3xl leading-tight font-semibold tracking-[-0.03em] text-balance sm:text-4xl">{title}</h2>
      <p className="mt-5 text-lg leading-8 text-muted-foreground">{children}</p>
    </div>
  )
}

function Feature({
  title,
  body,
  points,
  mockup,
  flip = false,
}: {
  title: string
  body: ReactNode
  points: string[]
  mockup: ReactNode
  flip?: boolean
}) {
  return (
    <article className="grid items-center gap-10 lg:grid-cols-2 lg:gap-16">
      <div className={flip ? 'min-w-0 lg:order-2' : 'min-w-0'}>
        <h3 className="text-2xl font-semibold tracking-tight text-balance">{title}</h3>
        <p className="mt-4 leading-7 text-muted-foreground">{body}</p>
        <ul className="mt-6 grid gap-2 text-sm">
          {points.map((point) => (
            <li key={point} className="flex items-start gap-2.5">
              <span className="mt-2 size-1.5 shrink-0 rounded-full bg-brand" />
              {point}
            </li>
          ))}
        </ul>
      </div>
      <div className={flip ? 'min-w-0 lg:order-1' : 'min-w-0'}>{mockup}</div>
    </article>
  )
}

const details: { icon: ReactNode; title: string; body: string }[] = [
  {
    icon: <MessageCircleQuestionIcon className="size-5" />,
    title: 'Questions wait for you',
    body: 'When an agent needs a choice, it asks with buttons or a text field and pauses until someone answers.',
  },
  {
    icon: <UsersIcon className="size-5" />,
    title: 'Spaces for teams',
    body: 'Owners manage keys and connectors; members run agents. Nothing in a space is visible from another.',
  },
  {
    icon: <KeyRoundIcon className="size-5" />,
    title: 'Secrets encrypted at rest',
    body: 'Environment variables and connector credentials are sealed with XChaCha20-Poly1305 and are write-only.',
  },
  {
    icon: <BoxIcon className="size-5" />,
    title: 'One binary',
    body: 'A single Rust executable serves the API and the web app. The container image is the same binary.',
  },
  {
    icon: <DatabaseIcon className="size-5" />,
    title: 'SQLite or Postgres',
    body: 'SQLite with no setup, or point TUTTOFARE_DATABASE_URL at Postgres. Migrations run on start.',
  },
  {
    icon: <FileJsonIcon className="size-5" />,
    title: 'A typed HTTP API',
    body: 'Everything the web app does goes through a documented OpenAPI API, with bearer tokens for scripts.',
  },
]

function Details() {
  return (
    <section className="border-y bg-muted/40">
      <div className="mx-auto max-w-6xl px-4 py-20 sm:px-6 sm:py-24">
        <SectionIntro eyebrow="Built to run for months" title="The parts you only notice when they are missing">
          Restarts resume every running agent. A crashed process comes back with backoff. People and agents only
          ever see their own space.
        </SectionIntro>
        <div className="mt-14 grid gap-px overflow-hidden rounded-2xl border bg-border sm:grid-cols-2 lg:grid-cols-3">
          {details.map((detail) => (
            <div key={detail.title} className="bg-background p-6">
              <span className="flex size-9 items-center justify-center rounded-lg bg-brand-soft text-brand">
                {detail.icon}
              </span>
              <h3 className="mt-4 font-semibold">{detail.title}</h3>
              <p className="mt-2 text-sm leading-6 text-muted-foreground">{detail.body}</p>
            </div>
          ))}
        </div>
      </div>
    </section>
  )
}

function Deploy() {
  return (
    <section className="mx-auto max-w-6xl px-4 py-20 sm:px-6 sm:py-28">
      <div className="grid items-center gap-10 lg:grid-cols-[1fr_1.15fr] lg:gap-16">
        <div className="min-w-0">
          <p className="text-sm font-medium text-brand">Deploy</p>
          <h2 className="mt-3 text-3xl leading-tight font-semibold tracking-[-0.03em] sm:text-4xl">Running in one command</h2>
          <p className="mt-5 text-lg leading-8 text-muted-foreground">
            Start the container, then open the setup link it prints to create the admin account. Add a model key and
            make your first agent.
          </p>
          <div className="mt-8 flex flex-wrap gap-3 text-sm">
            <Link
              to="/docs/$slug"
              params={{ slug: 'docker' }}
              className="inline-flex h-10 items-center gap-2 rounded-lg bg-primary px-4 font-medium text-primary-foreground"
            >
              Docker guide <ArrowRightIcon className="size-4" />
            </Link>
            <Link
              to="/docs/$slug"
              params={{ slug: 'postgres' }}
              className="inline-flex h-10 items-center rounded-lg border bg-card px-4 font-medium hover:bg-muted"
            >
              Use Postgres
            </Link>
          </div>
        </div>
        <div className="grid min-w-0 gap-3">
          <CopyCommand command={dockerRun} />
          <div className="rounded-xl border bg-card p-4 font-mono text-xs leading-6 text-muted-foreground">
            <span className="text-amber-600 dark:text-amber-400">WARN</span> no accounts yet. Create the admin account
            at{' '}
            <span className="break-all text-foreground">http://localhost:8080/setup?token=…</span>
          </div>
        </div>
      </div>
    </section>
  )
}

function Code({ children }: { children: ReactNode }) {
  return <code className="rounded-md border bg-muted px-1.5 py-0.5 font-mono text-[0.85em] text-foreground">{children}</code>
}
