# Task cards

<!-- markdownlint-disable MD013 -->

[English](task-cards.md) | [한국어](task-cards.ko.md)

A task card is a handoff note for work that takes more than one session. The agent writes the plan and the current state. memnest adds everything you said, word for word. A new session opens the card and continues, in the same agent or another one.

## Using one

Ask for it:

> Make a task card for this migration.

The next day, in a new session:

> Continue the migration card.

When the work is finished:

> The migration is done.

The agent also saves a card on its own when work clearly continues later, after a decision, and when you stop for the day.

## What a card looks like

```text
Blog migration

Goal          move 240 posts to the new site, keep every URL
Decisions     images are re-uploaded, never linked (12-24)
Done          posts 1 to 80, redirects tested
Next          posts 81 to 160, waiting for the new logo

User's own words
- 12-24 10:12  never leave images as external links
- 12-24 15:40  skip the drafts from 2019
```

The upper part is rewritten with each save. The lower part is yours: memnest appends your messages itself, so a summary cannot lose them. When it grows past 8,000 characters the oldest messages are dropped from the card. They remain in the captured conversation.

## Behaviour in each agent

| Agent | How the card stays present |
| --- | --- |
| pi | An open card is part of the system prompt, so compaction cannot summarize it away. |
| Claude Code, Codex | A hook lists cards with your first prompt. After a compaction it brings back your latest words and asks the agent to reopen the card. |
| Other MCP clients | The `task_card` tool works. Without a hook, your messages are not added. |

At the start of a session the agent sees the titles of up to 20 open cards, the most relevant first. Card texts are read only when a card is opened. Up to three can be open at once.

## The tool

| Call | Effect |
| --- | --- |
| `task_card action=save title="…" text="…"` | Create a card, or replace the one with the same title |
| `task_card action=list text="topic"` | Find cards by topic, or list the newest without `text` |
| `task_card action=get title="…"` | Open a card for this session |
| `task_card action=close title="…"` | Stop adding messages when you move to other work |
| `task_card action=done title="…"` | Finish. It leaves the list and can still be opened. |

A card holds up to 12,000 characters, and cards are visible from every folder. In pi, `/memnest-cards` shows them without involving the model.

## Good to know

- An open card collects your messages until it is closed. If you switch to something unrelated, say so and the agent closes it.
- A card's next steps are a plan. The card tells the agent that they are not your approval.
- A card is only as current as its last save. Say "save the card" before you leave.
- Replaced versions stay readable by ID.

In a replay of a real five-day session, continuing from a card used 174,000 tokens of context instead of 321,000. The experiments behind the design are in [task card measurements](notes/task-cards-measurements.md).
