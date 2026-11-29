---
title: Models and providers
description: "Connect built-in model providers with an API key, optionally through a proxy, or add your own OpenAI-compatible endpoints."
group: Use
order: 2
---

Agents choose a model as `provider/model`, for example `anthropic/claude-sonnet-5-5`. Providers are set per
space in **Settings → Model providers**.

## Built-in providers

These are the API-key providers that the pinned pi release supports, including Anthropic, OpenAI, Google
Gemini, xAI, OpenRouter, Mistral, DeepSeek, Groq, Cerebras, Fireworks, Together AI and others. One is
connected when the space has a [secret](/docs/secrets) of that name, such as `ANTHROPIC_API_KEY`. Connecting
one here stores the key as that secret; a space that reads its secrets from Infisical connects it by adding
the secret in Infisical.

The model list comes from pi itself, so it matches what the agent runtime can actually call.

### Base URL

A built-in provider can send its requests to another address, such as a proxy or gateway in front of
Anthropic. Set it when connecting the provider, or with **Base URL** on a connected one. It must be an
`http` or `https` URL, such as `https://gateway.example.com`; leave it empty to use the provider's own API.

The provider keeps its own API, models and capabilities, images included, so the address must speak that
API (for Anthropic, `POST {base_url}/v1/messages`). Use an
[OpenAI-compatible endpoint](#openai-compatible-endpoints) instead for servers that only speak the OpenAI
API; their models count as text-only. The key is still the provider's secret, and the agents make these
requests from the server, so the address can be on your private network. Changing the base URL restarts
the running agents that use the provider, and disconnecting the provider clears it.

## OpenAI-compatible endpoints

Add any server that speaks the OpenAI API, such as vLLM, llama.cpp, Ollama, LM Studio or a gateway:

- a **name** and an **id** (the `provider` part of `provider/model`),
- the **base URL**, for example `http://10.0.0.7:8000/v1`,
- optionally, the **secret** that holds its API key, such as `VLLM_API_KEY`. When the space keeps its
  secrets on the server, you can type the key here and it is stored as that secret; with Infisical, add it
  there,
- the **models** it serves. **Probe** fills them in from `GET {base_url}/models`.

Endpoints without a key work too. An agent whose endpoint names a secret the space does not have does not
start; it waits and says which secret is missing. The server makes these requests itself, so an endpoint can be anything the
server can reach, including addresses on your private network.

Editing an endpoint restarts the running agents that use it. An endpoint in use cannot be deleted.

## Rules

- Creating an agent, or switching one, to a built-in provider without its key is refused.
- Keys are [secrets](/docs/secrets) of the space: owners can replace them; nobody can read them back.
