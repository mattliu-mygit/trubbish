import { createFakeHost } from "solid-ditto/plugin-page";
import type { ChatResponse, HistoryLine } from "../src/api.gen";
import { cargo, devin, GIB, kernel, mapped, memoryOf, viewOf, vite, watcher } from "../src/fixtures";

// Shows the page as Prompting Time will: in an iframe sandboxed to scripts only, so the page talks
// to this window through postMessage alone, here with a fake host that answers from the fixtures.
// `npm run dev`, then open /dev/index.html. ?theme=dark or ?theme=light sets the theme; ?state=empty
// shows no scan yet; ?memory=critical puts memory under critical pressure, with a file watcher
// holding a full core. Narrow the window below 640 pixels for the Ask tab. Nothing here is real data.
const frame = document.createElement("iframe");
frame.title = "Trubbish";
frame.sandbox.add("allow-scripts");
frame.src = `/index.html${location.search}`;
document.body.append(frame);

const params = new URLSearchParams(location.search);
const theme = params.get("theme");

/** The last 6 days of totals, so Last 30 days has a chart. */
const history: HistoryLine[] = [5, 4, 3, 2, 1, 0].map((ago, at) => ({
  at: new Date(Date.parse(mapped.finished_at!) - ago * 86_400_000).toISOString(),
  used: (540 + at * 6) * GIB,
  free: (386 - at * 6) * GIB,
  can_be_deleted: (150 + at * 4) * GIB,
  check_first: 3 * GIB,
}));
const view = params.get("state") === "empty" ? viewOf(null) : viewOf(mapped, { history });
const memory = params.get("memory") === "critical" ? memoryOf({ pressure: "critical", groups: [cargo, devin, kernel, vite, watcher] }) : memoryOf();
const chat: ChatResponse = { format: 1, chat_id: null, ai: null, model: null, effort: null, context_budget: null, next: { ai: "claude" }, level: "auto", chat: null };

const actions: Record<string, (args: string[]) => unknown> = {
  view: () => view,
  memory: () => memory,
  held: () => ({ available: false, entries: [] }),
  "clean-progress": () => ({ cleaning: null }),
  "scan-progress": () => ({ format: 1, progress: null }),
  "item-tree": (args) => ({ format: 1, id: args[0], whole_only: null, tree: null }),
  "chat-read": () => chat,
  "chat-list": () => ({ chats: [], next: null }),
  "chat-choices": (args) => ({ ai: args.at(-1), fetchedAt: "2026-12-24T09:30:00Z", stale: false, families: [{ id: "opus", label: "Opus", options: [{ model: "opus", label: "Opus", effort: null, fast: false, window: null }] }] }),
  "chat-choose": () => chat,
  "scan-now": () => "Trubbish is scanning now.\n",
};
const host = createFakeHost({ confirm: (action, args) => window.confirm(`Run ${action} ${args.join(" ")}?`), confirmActions: ["clean", "put-back", "memory-stop", "chat-level", "chat-answer"], actions });
host.listen((message) => frame.contentWindow?.postMessage(message, "*"));
window.addEventListener("message", (event) => {
  if (event.source !== frame.contentWindow) return;
  host.post(event.data);
  if (theme === "dark" || theme === "light") host.send({ type: "theme", mode: theme });
});
