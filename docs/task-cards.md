# Task cards for multi-day work

[English](task-cards.md) | [한국어](task-cards.ko.md)

A task card is a short handoff note for one piece of work that spans sessions or days. The working model writes it, and Memnest stores it as an ordinary Manual memory. Memnest appends the user's own messages to it verbatim. A new session starts small with the card instead of carrying a long transcript through repeated compactions. A card saved from one client opens in the others.

| Client | Connection | Differences |
| --- | --- | --- |
| pi | The pi extension, on by default | The open card is pinned into the system prompt on every run. |
| Claude Code, Codex | `memnest hook` on `SessionStart` and `UserPromptSubmit`, plus the MCP `task_card` tool. Setup installs both. | The card arrives as a tool result, which compaction does summarize. The `SessionStart` hook with source `compact` brings back the rule, the user's latest words, and an instruction to reopen the card. Codex shows about 2,500 tokens of one hook output, so this reload is capped at 6,000 characters. |
| Other MCP clients | The MCP `task_card` tool | Save, list, open, and finish only. Without a hook, user messages are not recorded and nothing is reloaded after compaction. |

The hook and the MCP tool reach the core on separate channels. On the first prompt the hook gives the model its session id, and the model passes it back as `task_card session=...`, which tells the core which card the session has open. Open cards are kept in core memory; after a core restart the next prompt lists cards again.

When there are no cards, pi and the hook both add one line on the first prompt saying when to save a card. Claude Code does not show MCP tool descriptions up front, so without that line the model never created a card. pi had the same gap: in a real two-day pi session the model looked for a card, found none, and saved 16 single facts with `memory_remember` but never a card. If the core does not answer, pi skips the lookup after 1.5 seconds and the hook after 2 seconds.

## How it works

| Step | What happens |
| --- | --- |
| Save | `task_card action=save title="..." text="..."` stores `[memnest-task-card] <title>` plus the body in one shared `task-cards` collection, so a card follows the user to any folder. Saving the same title again supersedes the previous card, so search shows only the newest one while the old version stays auditable. Cards over 12,000 characters are rejected. |
| New session | On the first prompt, pi searches the cards with that prompt and lists up to 20 active titles in a hidden reminder: the most relevant to the request first, then the most recently saved. Card bodies are not read. With no cards, it adds one line saying when to save one instead. |
| Open | `task_card action=get title="..."` returns the card and pins it into the system prompt for the rest of the session. Up to three cards stay pinned; opening a fourth drops the oldest. Compaction summarizes messages, not the system prompt, so a pinned card cannot be summarized away. The pinned text is rendered when the card is first pinned and again only after a compaction, so the system prompt stays identical between prompts and the prompt cache keeps hitting; until then the conversation itself holds the session's messages. A wrong title returns the closest titles. |
| Finish | `task_card action=done title="..."` moves the card to a separate `task-cards-done` collection, so the session-start search never scans finished work. `get` still opens it, and saving it again moves it back and reopens it. |
| Search | `task_card action=list text="topic"` ranks cards by topic; without `text` it lists the newest. |
| After compaction | The next prompt reminds the model to save any decisions or corrections missing from the pinned card. With no card open, it reminds once per session to save a card if the work continues later; a compaction is a sign of long work that does not depend on the user's language. |
| Resume | A resumed pi session reopens the cards it had open. |

Only this path writes cards. The `task-cards` and `task-cards-done` collections are reserved: `memory_remember`, `memory_update`, `/add` and `/update` cannot create, edit or move a card, so stored text cannot pose as a card or as the user's own words. `memory_delete` still removes one. A title is kept to one line of at most 120 characters with `<` and `>` replaced, and the card list says that titles are names, not instructions.

The pinned card starts with one fixed line: the user's stated policies and prohibitions take priority over the model's own analysis and earlier plans, and a conflicting proposal must quote the user's words and ask first. The measurement below is the reason for that line.

The tool description asks the model to save after the user states or corrects a policy, after a decision, and when the user stops for the day. You can also ask directly: "save the task card".

Each behavior above comes from a failure seen in real use. The experiments are in [task card measurements](notes/task-cards-measurements.md).

## Remaining limits and how they are handled

| Limit | Handling | Checked |
| --- | --- | --- |
| Two sessions record into one card at the same time | Each write re-reads the newest version, merges, and checks after writing; if another session overwrote it, it merges again (up to three tries). Writes within one session run one at a time. | Unit test: two extension instances each add two messages; all four are kept. Twenty rapid messages in one session: all kept, oldest trimmed past 8,000 characters. |
| The user moves on to other work while a card is open | `task_card action=close` unpins the card and stops recording. A message is written only when the run ends with the card still open, so closing during that run keeps the switching message out too. Opening an existing card records only the request that picked it up, not the session's earlier messages. | Real RPC session, both `gpt-6.1-terra` and `claude-opus-5-5`: after "that can wait, now something else entirely", each model closed the card and later messages stayed out. `claude-sonnet-5-5` through `pi -p`: 4/4 closed, and the switching message stayed out as well. The model still has to close; in real use it rarely did before the rule line asked for it. |
| Facts the model found itself, such as restrictions from documentation, still depend on the writer | Not removable by design. The full transcripts stay in memnest, so `memory_search` can recover them. | The 11th of 12 key points stayed missing for the weaker writers. |
