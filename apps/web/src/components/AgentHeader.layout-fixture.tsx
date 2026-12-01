// Bundled for the browser by AgentHeader.layout.test.ts: a sub-agent's header as its page shows it.
import { type Agent, getAgentOptions } from '@tuttofare/api'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createRoot } from 'react-dom/client'
import { MemoryRouter, Route, Routes } from 'react-router'
import { AgentHeader, PowerButton } from '@/components/AgentHeader'
import { SidebarProvider } from '@/components/ui/sidebar'

const parent: Agent = {
  id: '01a22bfe-1382-707a-804c-2a7dd880de93',
  space_id: 'space',
  name: 'Research lead with a long name',
  description: '',
  avatar: { style: 'bottts-neutral', seed: 'parent' },
  model: 'anthropic/claude-sonnet-5-5',
  instructions: '',
  desired_state: 'running',
  status: { state: 'running', busy: false, pending_input: [], restarts: 0, skill_drafts: [] },
  max_subagents: 5,
  created_at: 0,
  updated_at: 0,
}

// The test picks the model and whether the details panel is open.
const root = document.getElementById('root')
const panelOpen = root?.dataset.panel === 'open'

const child: Agent = {
  ...parent,
  id: '01a22c00-b288-705c-9bab-55dfe3af0d88',
  name: 'Count the files in src and report the total',
  model: root?.dataset.model ?? 'openai/gpt-5',
  avatar: { style: 'bottts-neutral', seed: 'child' },
  subtask: { parent_id: parent.id, task: 'Count the files', state: 'working', computer: 'shared' },
}

const queries = new QueryClient()
queries.setQueryData(getAgentOptions({ path: { id: parent.id } }).queryKey, parent)

if (root) {
  createRoot(root).render(
    <QueryClientProvider client={queries}>
      <MemoryRouter initialEntries={[`/s/space/agents/${child.id}`]}>
        <Routes>
          <Route
            path="/s/:spaceId/agents/:id"
            element={
              <SidebarProvider>
                {/* As in the app: the sidebar takes 16rem from md up, the details panel 24rem from lg up;
                    below those they are sheets. */}
                <div className="flex w-full">
                  <div className="hidden w-64 shrink-0 md:block" />
                  <div className="min-w-0 flex-1">
                    <AgentHeader
                      agent={child}
                      power={<PowerButton running pending={false} onClick={() => {}} />}
                      panelOpen={panelOpen}
                      onTogglePanel={() => {}}
                    />
                  </div>
                  {panelOpen && <div className="hidden w-96 shrink-0 lg:block" />}
                </div>
              </SidebarProvider>
            }
          />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  )
}
