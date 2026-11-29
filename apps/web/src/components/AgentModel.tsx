import { type Agent, problemMessage, updateAgentMutation } from '@tuttofare/api'
import { useMutation } from '@tanstack/react-query'
import { useState } from 'react'
import { toast } from 'sonner'
import { ModelPicker } from '@/components/ModelPicker'

/** The agent's model and provider: picking another one saves it at once. */
export function AgentModel({ agent, onSaved }: { agent: Agent; onSaved: (agent: Agent) => void }) {
  // Bumped when a switch fails, so the picker goes back to the agent's model.
  const [attempt, setAttempt] = useState(0)
  const update = useMutation({
    ...updateAgentMutation(),
    onSuccess: (updated) => {
      onSaved(updated)
      toast.success(`Switched to ${updated.model}`)
    },
    onError: (error) => {
      setAttempt((n) => n + 1)
      toast.error(problemMessage(error))
    },
  })
  return (
    <div className="grid gap-2">
      <ModelPicker
        key={`${agent.model}:${attempt}`}
        name="model"
        defaultValue={agent.model}
        disabled={update.isPending}
        onPick={(model) => update.mutate({ path: { id: agent.id }, body: { model } })}
      />
      {agent.desired_state === 'running' && (
        <p className="text-xs text-muted-foreground">
          Switching restarts the agent and stops what it is doing. The conversation is kept.
        </p>
      )}
    </div>
  )
}
