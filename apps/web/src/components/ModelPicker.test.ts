import { describe, expect, test } from 'bun:test'
import type { ProviderOption } from '@tuttofare/api'
import { customItem, matchesQuery, type ModelItem } from './ModelPicker'

const sonnet: ModelItem = {
  value: 'anthropic/claude-sonnet-5-5',
  label: 'Claude Sonnet 5.5',
  modelId: 'claude-sonnet-5-5',
  providerId: 'anthropic',
  providerName: 'Anthropic',
  detail: '1M context',
}

const providers = [
  {
    id: 'anthropic',
    name: 'Anthropic',
    group: 'Anthropic',
    kind: 'builtin',
    connected: true,
    models: [{ id: 'claude-sonnet-5-5', name: 'Claude Sonnet 5.5', reasoning: true, images: true }],
  },
  { id: 'ollama', name: 'Ollama', group: 'Ollama', kind: 'custom', connected: true, models: [] },
] as ProviderOption[]

describe('matchesQuery', () => {
  test('matches every word against provider, id and name', () => {
    expect(matchesQuery(sonnet, '')).toBe(true)
    expect(matchesQuery(sonnet, 'sonnet')).toBe(true)
    expect(matchesQuery(sonnet, 'anthropic 5.5')).toBe(true)
    expect(matchesQuery(sonnet, 'SONNET 5-5')).toBe(true)
    expect(matchesQuery(sonnet, 'sonnet opus')).toBe(false)
  })
})

describe('customItem', () => {
  test('offers an unlisted model of a known provider', () => {
    expect(customItem('ollama/llama4:70b', providers)).toMatchObject({
      value: 'ollama/llama4:70b',
      providerName: 'Ollama',
      custom: true,
    })
  })

  test('stays out of the way otherwise', () => {
    expect(customItem('sonnet', providers)).toBeNull()
    expect(customItem('anthropic/claude-sonnet-5-5', providers)).toBeNull()
    expect(customItem('unknown/model', providers)).toBeNull()
    expect(customItem('ollama/', providers)).toBeNull()
    expect(customItem('ollama/a b', providers)).toBeNull()
  })
})
