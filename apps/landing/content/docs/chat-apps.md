---
title: Chat apps
description: "Talk to your agents from Telegram, Discord and Slack."
group: Use
order: 8
---

Each agent can have its own bot on Telegram, Discord and Slack. You message the bot as you would a person,
and the agent answers there. Tuttofare connects to each platform itself, so the server needs no public
address: it works on a laptop as well as on a server.

## Give an agent a bot

Open the agent's panel and find **Chat apps**. Choose **Set up** next to a platform and paste the bot's
tokens. Tuttofare checks them with the platform before saving them, and keeps them encrypted like secrets.
One bot answers for one agent: give each agent its own.

- **Telegram:** message [@BotFather](https://t.me/BotFather), send `/newbot`, and paste the token it gives
  you.
- **Discord:** create an application in the [Developer Portal](https://discord.com/developers/applications),
  open **Bot**, reset the token and paste it. People can message a bot they share a server with: once it is
  set up, the bot's name links to a page that adds it to one of your servers.
- **Slack:** [create an app](https://api.slack.com/apps), then:
  1. turn on **Socket Mode** and make an app-level token with the `connections:write` scope;
  2. under **App Home**, turn on the **Messages** tab;
  3. under **Event Subscriptions**, subscribe to the `message.im` bot event;
  4. under **OAuth & Permissions**, add the `chat:write` and `im:history` bot scopes and install the app.

  Paste the bot token (`xoxb-…`) and the app-level token (`xapp-…`).

Bots read direct messages only. They do not answer in groups, servers or channels.

## Link your account and pick agents

A bot only answers people who linked their account on that platform. To link yours, choose **Link my
account** under the bot in the agent's panel. You get a one-time code, valid for 10 minutes:

- On Telegram, follow the link to the bot and press **Start**.
- On Discord and Slack, send the bot `link XXXX-XXXX` in a direct message.

You link each platform once: the same account then reaches every agent's bot on that platform. Linking
through an agent's bot also picks that agent for you. To talk to more agents, tick **Talk to me there** in
each one's panel; untick it to stop. Bots tell people who have not linked their account, or not picked
the agent, what to do, and pass nothing on to the agent. You see and unlink your accounts in your
profile.

You can only talk to agents of the spaces you belong to.

## Conversations

A message reaches the agent in the same conversation you see in the web app, headed with where it came
from and who sent it:

```text
[telegram message from Ann <ann@example.com>, ref 0193…]
Can you check the build?
```

When the agent finishes its work, its last message goes back to the chat. If it is busy, the bot says so,
and the agent reads your message after its current work. Long answers arrive in several parts.

When the agent asks a question (such as a confirmation), the bot points you at the web app, where you
answer it. Stopped agents do not start for chat messages: the bot tells you to start the agent first.

Agents only send messages that answer one of yours. They cannot write to you first yet.
