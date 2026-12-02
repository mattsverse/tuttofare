import { listAgentMemoriesOptions, type Memory, problemMessage } from '@tuttofare/api'
import { keepPreviousData, useQuery } from '@tanstack/react-query'
import { PinIcon } from 'lucide-react'
import { useDeferredValue, useId, useState } from 'react'
import { Input } from '@/components/ui/input'

/** How many memories show before "Show all". */
const FIRST = 5

/** What the agent remembers, newest first with pinned ones on top. Only the agent writes them. */
export function AgentMemories({ agentId }: { agentId: string }) {
  const inputId = useId()
  const [query, setQuery] = useState('')
  const [expanded, setExpanded] = useState(false)
  const search = useDeferredValue(query.trim())
  const memories = useQuery({
    ...listAgentMemoriesOptions({ path: { id: agentId }, query: search ? { query: search } : undefined }),
    placeholderData: keepPreviousData,
  })
  const all = memories.data ?? []
  const shown = expanded ? all : all.slice(0, FIRST)
  const empty = memories.isSuccess && all.length === 0

  return (
    <div className="grid gap-3">
      <label htmlFor={inputId} className="text-sm font-medium text-muted-foreground">
        Memories
      </label>
      {empty && !search ? (
        <p className="text-xs text-muted-foreground">
          Nothing yet. The agent saves what it will need again, such as your preferences, and pins what should shape every
          conversation.
        </p>
      ) : (
        <Input
          id={inputId}
          type="search"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          placeholder="Search memories"
        />
      )}
      {memories.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(memories.error)}
        </p>
      )}
      {empty && search && <p className="text-xs text-muted-foreground">No memory matches.</p>}
      {shown.length > 0 && (
        <ul className="grid gap-2">
          {shown.map((memory) => (
            <MemoryItem key={memory.id} memory={memory} />
          ))}
        </ul>
      )}
      {all.length > FIRST && (
        <button
          type="button"
          className="justify-self-start text-xs text-muted-foreground underline underline-offset-2 hover:text-foreground"
          onClick={() => setExpanded(!expanded)}
        >
          {expanded ? 'Show fewer' : `Show all ${all.length}`}
        </button>
      )}
    </div>
  )
}

function MemoryItem({ memory }: { memory: Memory }) {
  const updated = new Date(memory.updated_at)
  return (
    <li className="grid gap-1 rounded-md border px-3 py-2 text-sm">
      <p className="whitespace-pre-wrap wrap-anywhere">{memory.content}</p>
      <p className="flex items-center gap-1 text-xs text-muted-foreground">
        {memory.pinned && (
          <>
            <PinIcon className="size-3" aria-hidden />
            <span>Pinned ·</span>
          </>
        )}
        <time dateTime={updated.toISOString()}>{updated.toLocaleDateString(undefined, { dateStyle: 'medium' })}</time>
      </p>
    </li>
  )
}
