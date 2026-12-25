/**
 * pi-memnest /relay: continue a long conversation in a new session, in the same window.
 *
 * The working model saves the task card, memnest checks that the card can be read back, and pi
 * replaces the session with one that has only that card open. Anything that would lose work
 * (a failed save, memnest down, a cancel, running subagents) leaves the current session as it is.
 */

import { randomUUID } from "node:crypto";
import { oneLine, say } from "./commands.js";
import { memoryReadAllowed } from "./model-policy.js";
import { ENTRY, within, type CardControl } from "./task-card.js";

type Call = (path: string, body?: unknown, method?: "GET" | "POST" | "DELETE") => Promise<{ text: string; error: boolean }>;
// [English, Korean]: a refusal the user must act on is shown in both.
type Reason = [string, string];

const TYPE = "memnest-relay";
// A core that is loading its embedding model holds /health for several seconds.
const WAIT_MS = 15000;
const CANCELLED: Reason = ["/relay was cancelled.", "/relay를 취소했습니다."];

// Both prompts are custom messages, so the card never records them as the user's own words.
const savePrompt = (title?: string) =>
	`[memnest /relay] The user wants to continue this work in a fresh session that sees only the task card, not this conversation. Do only this now: ${
		title
			? `call task_card action=save with the exact title "${title}"`
			: "call task_card action=save with a short title for the work this conversation is about (if a saved card already covers this same work, open it with action=get first and save under its exact title)"
	}. Save even if little changed, and write the complete body: everything since the last save that the next session needs, with paths, decisions, current state, and exact next steps. Under next and waiting, mark every step that still needs the user's approval or answer as waiting for the user; this request approves nothing. Start no other work. After the save succeeds, stop with one short line in the user's language.`;
const CONTINUE =
	"[memnest /relay] This session continues the work in the pinned task card. memnest wrote this message, not the user, and it approves nothing. Start the card's next step now if the card shows that the user already asked for it or approved it, without redoing finished work. If that step is waiting for the user's approval or answer, or it is unclear whether it was approved, do not start it: say briefly what is waiting and ask. Reply in the language of the user's own words in the card.";

export function installRelay(pi: any, { call, url, cards }: { call: Call; url: string; cards: CardControl }): void {
	let running = false;
	let aborted = false;
	let subagents = false;
	pi.on("agent_settled", (event: any) => {
		aborted = event?.aborted === true;
	});
	// pi-subagents announces its in-process RPC at every session start; without it there is nothing to ask.
	pi.events?.on?.("subagents:rpc:v1:ready", () => {
		subagents = true;
	});

	// A replaced session starts on pi's default model; the same conversation should keep its own.
	pi.on("session_start", async (event: any, ctx: any) => {
		if (event?.reason !== "new") return;
		const kept = ctx.sessionManager.getBranch().find((e: any) => e.customType === ENTRY && e.data?.model)?.data;
		if (!kept) return;
		const model = ctx.modelRegistry.find(kept.model.provider, kept.model.id);
		if (model && (ctx.model?.provider !== model.provider || ctx.model?.id !== model.id)) await pi.setModel(model);
		if (kept.thinking) pi.setThinkingLevel(kept.thinking);
	});

	/** Running subagents of this session, or undefined when pi-subagents does not answer. */
	const activeSubagents = () =>
		new Promise<number | undefined>((resolve) => {
			if (!subagents) return resolve(0);
			const requestId = randomUUID();
			const done = (count?: number) => {
				clearTimeout(timer);
				off?.();
				resolve(count);
			};
			const timer = setTimeout(done, WAIT_MS);
			const off = pi.events.on(`subagents:rpc:v1:reply:${requestId}`, (reply: any) => done(reply?.data?.fleet?.totalActive));
			pi.events.emit("subagents:rpc:v1:request", { version: 1, requestId, method: "status", source: { extension: "pi-memnest" } });
		});

	const blocked = async (ctx: any): Promise<Reason | undefined> => {
		if (!memoryReadAllowed(ctx)) return ["This model may not read memory (MEMNEST_ALLOWED_MODEL_PROVIDERS).", "이 모델은 기억을 읽을 수 없게 설정되어 있습니다(MEMNEST_ALLOWED_MODEL_PROVIDERS)."];
		const [health, active] = await Promise.all([within(call("/health", undefined, "GET"), { text: "", error: true }, WAIT_MS), activeSubagents()]);
		if (health.error) return [`Memnest does not answer at ${url}. If it has just started, try again in a minute.`, `memnest가 응답하지 않습니다(${url}). 방금 켰다면 잠시 뒤 다시 실행하세요.`];
		if (active === undefined) return ["Could not check for running subagents.", "돌고 있는 서브에이전트가 있는지 확인하지 못했습니다."];
		if (active > 0) return [`${active} subagent(s) still running. Try again when they finish.`, `서브에이전트 ${active}개가 아직 돌고 있습니다. 끝난 뒤 다시 실행하세요.`];
		return undefined;
	};

	const messages = (ctx: any, role: string) => ctx.sessionManager.getBranch().filter((e: any) => e.type === "message" && e.message.role === role).length;

	async function relay(words: string, ctx: any): Promise<void> {
		const stay = ([en, ko]: Reason) => say(ctx, `Not moved to a new session. ${en}\n새 세션으로 바꾸지 않았습니다. ${ko}`, "warning");
		if (!ctx.hasUI) return stay(["/relay needs an interactive pi window.", "/relay는 대화형 pi 창에서만 씁니다."]);
		if (!ctx.isIdle()) {
			say(ctx, "/relay waits for the current work to finish. Esc stops that work and cancels /relay.\n하던 일이 끝나면 이어서 진행합니다. Esc를 누르면 하던 일을 멈추고 /relay도 취소합니다.");
			await ctx.waitForIdle();
			if (aborted) return stay(CANCELLED);
		}
		const file: string | undefined = ctx.sessionManager.getSessionFile();
		if (!file) return stay(["This session is not saved to a file, so you could not come back to it.", "이 세션은 파일로 저장되지 않아 나중에 돌아올 수 없습니다."]);
		const said = messages(ctx, "user");
		if (!said && !messages(ctx, "assistant")) return stay(["There is no conversation to continue yet.", "아직 이어갈 대화가 없습니다."]);
		let problem = await blocked(ctx);
		if (problem) return stay(problem);

		const open = cards.openTitles().reverse();
		let title: string | undefined = open[0];
		if (open.length > 1) {
			const labels = open.map((t, i) => oneLine(`${i + 1}. ${t}`));
			title = open[labels.indexOf(await ctx.ui.select("Which task card continues in the new session? / 어느 카드로 이어갈까요?", labels))];
			if (!title) return stay(CANCELLED);
		}

		say(ctx, "Saving the task card first. Esc cancels.\n먼저 작업 카드를 저장합니다. Esc를 누르면 취소합니다.");
		cards.takeSaved();
		aborted = false;
		pi.sendMessage({ customType: TYPE, content: savePrompt(title), display: false }, { triggerTurn: true });
		await ctx.waitForIdle();
		if (aborted) return stay(CANCELLED);
		if (messages(ctx, "user") !== said) return stay(["You sent another message meanwhile. Run /relay again when ready.", "그사이 새 메시지를 보내셨습니다. 준비되면 /relay를 다시 실행하세요."]);
		const saved = cards.takeSaved();
		const card = title ? saved.find((t) => t === title) : saved.at(-1);
		if (!card) return stay(["The task card was not saved.", "작업 카드가 저장되지 않았습니다."]);
		if (!(await cards.stored(card))) return stay(["The saved task card could not be read back.", "저장한 작업 카드를 다시 읽지 못했습니다."]);
		problem = await blocked(ctx);
		if (problem) return stay(problem);
		if (!ctx.isIdle()) return stay(["Other work started meanwhile. Run /relay again when it finishes.", "그사이 다른 작업이 시작됐습니다. 끝난 뒤 /relay를 다시 실행하세요."]);

		// Everything the new session needs is copied here: pi invalidates this ctx when it replaces the session.
		const id = ctx.sessionManager.getSessionId();
		const data = { titles: [card], model: ctx.model && { provider: ctx.model.provider, id: ctx.model.id }, thinking: ctx.thinkingLevel };
		const { cancelled } = await ctx.newSession({
			// The full .jsonl path marks a fork for the core's transcript watcher, which then captures the new turns.
			parentSession: file,
			setup: async (session: any) => {
				session.appendCustomEntry(ENTRY, data);
				// Without a name, a session that starts from CONTINUE is listed as "(no messages)" in /resume.
				session.appendSessionInfo(oneLine(card, 80));
			},
			withSession: async (next: any) => {
				const shown = oneLine(card, 80);
				say(next, `New session with only the task card "${shown}" open. To go back: /resume, or pi --session ${id}\n작업 카드 "${shown}"만 연 새 세션입니다. 이전 대화로 돌아가기: /resume 또는 pi --session ${id}`);
				try {
					if (words) await next.sendUserMessage(words);
					else await next.sendMessage({ customType: TYPE, content: CONTINUE, display: false }, { triggerTurn: true });
				} catch (error: any) {
					// pi treats an error thrown here as fatal and exits.
					if (words) next.ui.setEditorText(words);
					say(next, `The first request was not sent: ${oneLine(error?.message ?? error, 200)}\n첫 요청을 보내지 못했습니다. 직접 입력해 이어가세요.`, "error");
				}
			},
		});
		if (cancelled) stay(["The switch was cancelled.", "세션 전환이 취소됐습니다."]);
	}

	pi.registerCommand?.("relay", {
		description: "Save the task card and continue in a new session here (카드 저장 후 이 창에서 새 세션으로 이어가기)",
		handler: async (args: string, ctx: any) => {
			if (running) return say(ctx, "/relay is already running. Esc cancels it.\n/relay가 이미 진행 중입니다. Esc를 누르면 취소합니다.", "warning");
			running = true;
			try {
				await relay((args ?? "").trim(), ctx);
			} finally {
				running = false;
			}
		},
	});
}
