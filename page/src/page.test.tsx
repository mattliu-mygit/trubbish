import { fireEvent, waitFor, within } from "@testing-library/dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { formatLocalTime } from "solid-ditto";
import { CallError } from "solid-ditto/plugin-page";
import type { ChatSummary, ContextTokens } from "solid-ditto/chat";
import type { ChatResponse, Cleaning, CleaningItem, Held, Item, ItemTreeResponse, Node, ScanProgress, ScanTile, TreeNode, ViewResponse } from "./api.gen";
import { GIB, home, item, items, mapped, node, scanOf, temporary, viewOf } from "./fixtures";
import { shortTime } from "./format";
import { chatWidth } from "./App";
import { largest, MAX_TILES, mapTiles } from "./DiskMap";
import { historyView } from "./History";
import { CLEANING_POLL_MS, FREED_MS } from "./store";
import { renderWithFakeHost } from "./test/host";
import { STARTER } from "./Chat";
import { freesTogether } from "./Items";
import appCss from "./app.css?raw";

/** A fake Trubbish whose `view` answers `views.current`, `clean-progress` `cleaning`, and `held`
 * `held`, and `item-tree` `treeRead` when set, else `trees`, counting its calls and keeping the
 * arguments of each keep, unkeep, clean, and put-back. */
function trubbish(view: ViewResponse) {
  const fake = { current: view, views: 0, scans: 0, kept: [] as string[][], unkept: [] as string[][], cleaned: [] as string[][], stops: 0, dismissed: 0, cleaning: null as Cleaning | null, chat: { format: 1, chat_id: null, ai: null, model: null, effort: null, context_budget: null, next: { ai: "devin", model: "claude-opus-5-5-medium-fast" }, level: "auto", chat: null } as ChatResponse, sent: [] as string[][], chosen: [] as string[][], listed: [] as string[][], sendRefuses: null as string | null, held: { available: false, entries: [] as Held[] }, putBack: [] as string[][], putBackRefuses: null as string | null, progress: null as ScanProgress | null, trees: {} as Record<string, ItemTreeResponse>, treeRead: null as (() => unknown) | null, chats: [] as ChatSummary[], chatLists: [] as string[][], opened: [] as string[][], opens: {} as Record<string, ChatResponse>, levels: [] as string[][], saved: [] as string[][] };
  const actions = {
    view: () => (fake.views++, fake.current),
    "chat-read": () => fake.chat,
    "chat-send": (args: string[]) => {
      fake.sent.push(args);
      if (fake.sendRefuses) throw new CallError(fake.sendRefuses, { stage: "run", exit_code: 1, stderr: fake.sendRefuses });
      return fake.chat;
    },
    "chat-choose": (args: string[]) => (fake.chosen.push(args), fake.chat),
    // The chats whose title holds --query; a first page says older ones remain.
    "chat-list": (args: string[]) => {
      fake.chatLists.push(args);
      const query = args.includes("--query") ? args[args.indexOf("--query") + 1].toLowerCase() : "";
      const matching = fake.chats.filter((chat) => (chat.title ?? "").toLowerCase().includes(query));
      return args.includes("--before") ? { chats: matching.slice(1), next: null } : { chats: matching.slice(0, 1), next: matching.length > 1 ? "c1" : null };
    },
    "chat-open": (args: string[]) => (fake.opened.push(args), (fake.chat = fake.opens[args[0]])),
    "chat-level": (args: string[]) => (fake.levels.push(args), (fake.chat = { ...fake.chat, level: args[0] as "ask" | "auto" }), "The chat's agent runs at auto."),
    "save-settings": (args: string[]) => {
      fake.saved.push(args);
      fake.chat = { ...fake.chat, level: JSON.parse(args[0]).chat_level };
      return {};
    },
    // Devin's models, the first answer stale, as a list kept over an hour comes back.
    "chat-choices": (args: string[]) => (
      fake.listed.push(args),
      {
        ai: args.at(-1),
        fetchedAt: "2026-12-23T09:00:00Z",
        stale: fake.listed.length === 1,
        families: [
          {
            id: "claude-opus-5.5",
            label: "Claude Opus 5.5",
            options: [
              { model: "claude-opus-5-5-medium", effort: "medium", fast: false, label: "Claude Opus 5.5 Medium" },
              { model: "claude-opus-5-5-medium-fast", effort: "medium", fast: true, label: "Claude Opus 5.5 Medium Fast" },
              { model: "swe-1-6", effort: null, fast: false, label: "SWE-1.6" },
            ],
          },
        ],
      }
    ),
    "item-tree": (args: string[]) => fake.treeRead?.() ?? fake.trees[args[0]] ?? { format: 1, id: args[0], whole_only: null, tree: null },
    "clean-progress": () => ({ cleaning: fake.cleaning }),
    "scan-progress": () => ({ format: 1, progress: fake.progress }),
    clean: (args: string[]) => (fake.cleaned.push(args), "Trubbish is cleaning."),
    "clean-stop": () => (fake.stops++, "Trubbish stops cleaning once the item it's on is done."),
    "clean-dismiss": () => (fake.dismissed++, (fake.cleaning = null), ""),
    "scan-now": () => (fake.scans++, "Trubbish is scanning now.\n"),
    keep: (args: string[]) => (fake.kept.push(args), `Trubbish keeps ${args[0]}`),
    unkeep: (args: string[]) => (fake.unkept.push(args), `Trubbish no longer keeps ${args[0]}`),
    held: () => fake.held,
    "put-back": (args: string[]) => {
      fake.putBack.push(args);
      if (fake.putBackRefuses) throw new CallError(fake.putBackRefuses, { stage: "run", exit_code: 1, stderr: fake.putBackRefuses });
      fake.held = { available: true, entries: fake.held.entries.filter((entry) => entry.held_id !== args[0]) };
      return "Put back.";
    },
  };
  return { fake, actions };
}

/** A running scan's progress, walking with nothing counted, with `extra`. */
const progressOf = (extra: Partial<ScanProgress>): ScanProgress => ({
  started_at: "2026-12-23T10:00:00Z",
  step: "walking",
  root: "/Users/me",
  folders: 0,
  files: 0,
  bytes: 0,
  elapsed_seconds: 0,
  steps: [{ step: "walking", at: "2026-12-23T10:00:00Z", after_seconds: 0 }],
  current: null,
  files_per_second: 0,
  tiles: [],
  log: [],
  ...extra,
});

const tileOf = (path: string, gib: number, extra: Partial<ScanTile> = {}): ScanTile => ({ path, rest: false, private: gib * GIB, blocks: gib * GIB, files: 1, busy: false, folded: 0, children: [], ...extra });

/** The size list's row named `name`. */
const row = (container: HTMLElement, name: string) =>
  within(within(container).getByRole("region", { name: "What uses the disk" })).getByRole("button", { name: new RegExp(`^${name.replace(/[/.]/g, "\\$&")}`) });

describe("the summary", () => {
  it("leads with free space, then a bar of used space and when Trubbish scanned", async () => {
    const { actions } = trubbish(viewOf(scanOf([home, temporary])));
    const { container } = renderWithFakeHost({ actions });
    const summary = await within(container).findByRole("region", { name: "Summary" });
    expect(summary.querySelector(".t-big")?.textContent).toBe("358 GiB free of 926 GiB");
    expect(within(summary).getByRole("meter", { name: "Disk space used" })).toHaveAttribute("aria-valuetext", "568 GiB used, 358 GiB free");
    expect(summary.textContent).toContain(`scanned ${shortTime("2026-12-23T09:56:24Z")}`);
    // Nothing runs, so nothing says what runs now, and no clean freed anything.
    expect(within(container).queryByRole("region", { name: "Now" })).toBeNull();
    expect(summary.textContent).not.toContain("freed today");
  });

  it("says when there is no scan yet, and offers Start when Trubbish isn't running", async () => {
    const { actions } = trubbish(viewOf(null, { running: false }));
    const { host, container } = renderWithFakeHost({ actions });
    await within(container).findByText("No scan yet.");
    fireEvent.click(within(container).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(host.calls.some((call) => call.type === "start")).toBe(true));
  });

  it("before the first scan, asks for one with Scan now, since Trubbish doesn't scan as it starts", async () => {
    const { fake, actions } = trubbish(viewOf(null));
    const { container } = renderWithFakeHost({ actions });
    const summary = await within(container).findByRole("region", { name: "Summary" });
    await within(summary).findByText(/^Trubbish hasn't scanned this disk yet\. It scans only when you ask/);
    expect(within(summary).getByText(/^Or ask the agent in the chat to scan\./)).toBeInTheDocument();
    expect(within(summary).queryByText("No scan yet.")).toBeNull();
    // One Scan now, the page's call to action, not a second in the heading.
    const buttons = within(summary).getAllByRole("button", { name: "Scan now" });
    expect(buttons).toHaveLength(1);
    expect(buttons[0]).toHaveAttribute("data-variant", "primary");
    fireEvent.click(buttons[0]);
    await waitFor(() => expect(fake.scans).toBe(1));
  });

  it("Scan now asks Trubbish to scan, and while a scan runs reads Scanning…, off, and says why", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home])));
    const { host, container } = renderWithFakeHost({ actions });
    const button = await within(container).findByRole("button", { name: "Scan now" });
    fireEvent.click(button);
    await waitFor(() => expect(fake.scans).toBe(1));

    fake.current = viewOf(scanOf([home]), { scanning_since: "2026-12-23T10:00:00Z" });
    host.send({ type: "changed", files: ["scanning"] });
    await within(container).findByText("Scanning again…");
    const scanning = within(container).getByRole("button", { name: "Scanning…" });
    expect(scanning).toBeDisabled();
    expect(scanning).toHaveAttribute("title", "A scan is running; its results show here when it ends.");
  });

  it("measures the disk for the first time with what the scan has counted so far, on a bar with no fill", async () => {
    const { fake, actions } = trubbish(viewOf(null, { scanning_since: "2026-12-23T10:00:00Z" }));
    fake.progress = progressOf({ root: "/Users/me", folders: 90_000, files: 1_234_567, bytes: 310 * GIB, elapsed_seconds: 48 });
    const { host, container } = renderWithFakeHost({ actions });
    const now = await within(container).findByRole("region", { name: "Now" });
    await within(now).findByText("Scanning your home folder…");
    // One line says what it does, what it has counted, and that the first scan takes a while.
    expect(within(now).getByText(/^1\.2 million files, 310 GiB so far · 4\d s · the first scan takes a few minutes$/)).toBeInTheDocument();
    const bar = within(now).getByRole("progressbar");
    expect(bar).not.toHaveAttribute("aria-valuenow");
    expect(within(container).queryByText(/No scan yet/)).toBeNull();

    // Trubbish rewrites its progress; the page reads only it, not the whole view.
    const views = fake.views;
    fake.progress = { ...fake.progress, step: "checking", root: null, files: 2_000_000 };
    host.send({ type: "changed", files: ["scan-progress.json"] });
    await within(now).findByText("Checking what uses each item…");
    expect(fake.views).toBe(views);
  });

  it("keeps the last scan's verdict, map, list, and Clean during a rescan, the scan one line with its details folded", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items }), { scanning_since: "2026-12-23T10:00:00Z", totals: { can_be_deleted: 173 * GIB, check_first: 22.9 * GIB } }));
    fake.progress = progressOf({ root: "/private/tmp", folders: 12, files: 48_210, bytes: 3 * GIB, elapsed_seconds: 130, tiles: [tileOf("~/repos", 60)] });
    const { host, container } = renderWithFakeHost({ actions });
    const summary = await within(container).findByRole("region", { name: "Summary" });
    const now = await within(container).findByRole("region", { name: "Now" });
    await within(now).findByText("Scanning again: the temporary folder…");
    expect(within(now).getByText(/^48,210 files, 3\.0 GiB so far · 2 min 1\d s$/)).toBeInTheDocument();
    // The last scan's verdict stays, saying it is the last scan's.
    expect(summary.textContent).toContain("358 GiB free of 926 GiB");
    expect(summary.textContent).toContain("173 GiB can be deleted · 22.9 GiB to check first");
    expect(summary.textContent).toContain(`last scan ${shortTime("2026-12-23T09:56:24Z")}; this view updates when the new one ends`);
    // One map shows, the last scan's; the map so far and the log are behind Details, closed.
    const details = within(now).getByRole("group", { name: "Scan in progress" });
    expect(details).not.toHaveAttribute("open");
    expect(within(details).getByText("Details: the map so far and what the scan has seen")).toBeInTheDocument();
    expect(within(container).getByRole("region", { name: "Disk map" })).toBeInTheDocument();
    expect(within(container).getByRole("region", { name: "What uses the disk" })).toBeInTheDocument();
    // Its items can still be picked and cleaned.
    const list = within(container).getByRole("region", { name: "Items" });
    fireEvent.click(within(list).getByRole("checkbox", { name: "/home/me/repos/app/target" }));
    expect(await within(list).findByRole("button", { name: "Clean 1 item" })).toBeEnabled();

    // The scan ends: its view replaces the last, with no scan line.
    fake.current = viewOf(scanOf([home], { items }), { totals: { can_be_deleted: 173 * GIB, check_first: 22.9 * GIB } });
    host.send({ type: "changed", files: ["scanning"] });
    await waitFor(() => expect(within(container).queryByRole("group", { name: "Scan in progress" })).toBeNull());
    expect(within(container).getByRole("region", { name: "Summary" }).textContent).toContain(`scanned ${shortTime("2026-12-23T09:56:24Z")}`);
    expect(within(container).getByRole("button", { name: "Scan now" })).toBeEnabled();
  });

  it("keeps what Matt opened open while a scan's progress comes in every second", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items }), { scanning_since: "2026-12-23T10:00:00Z", history: [] }));
    fake.progress = progressOf({ folders: 12, files: 48_210, bytes: 3 * GIB, elapsed_seconds: 130, tiles: [tileOf("~/repos", 60)] });
    const { host, container } = renderWithFakeHost({ actions });
    const now = await within(container).findByRole("region", { name: "Now" });
    const details = (await within(now).findByRole("group", { name: "Scan in progress" })) as HTMLDetailsElement;
    const all = within(container).getByText(/^All items/).closest("details")!;
    details.open = true;
    fireEvent(details, new Event("toggle"));
    all.open = true;
    fireEvent(all, new Event("toggle"));
    for (let second = 1; second <= 3; second++) {
      fake.progress = { ...fake.progress!, files: 48_210 + second * 1000, elapsed_seconds: 130 + second };
      host.send({ type: "changed", files: ["scan-progress.json"] });
      fake.current = { ...fake.current };
      host.send({ type: "changed", files: ["scans/history.jsonl"] });
      await within(now).findByText(new RegExp(`^${(48_210 + second * 1000).toLocaleString("en-US")} files`));
    }
    expect(within(container).getByRole("group", { name: "Scan in progress" })).toBe(details);
    expect(details.open).toBe(true);
    expect(within(container).getByText(/^All items/).closest("details")).toBe(all);
    expect(all.open).toBe(true);

    fireEvent.click(within(container).getByRole("tab", { name: /Memory/ }));
    await waitFor(() => expect(within(container).getByRole("tab", { name: /Memory/ })).toHaveAttribute("aria-selected", "true"));
    for (let second = 4; second <= 6; second++) {
      fake.progress = { ...fake.progress!, files: 48_210 + second * 1000, elapsed_seconds: 130 + second };
      host.send({ type: "changed", files: ["scan-progress.json"] });
      fake.current = { ...fake.current };
      host.send({ type: "changed", files: ["scans/history.jsonl"] });
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    expect(within(container).getByRole("tab", { name: /Memory/ })).toHaveAttribute("aria-selected", "true");
  });

  it("keeps the scan's log lines, and its Details open, while its progress comes and goes", async () => {
    const line = (second: number) => ({ at: `2026-12-23T10:00:${String(second).padStart(2, "0")}Z`, text: `~/f${second}: Not readable` });
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items }), { scanning_since: "2026-12-23T10:00:00Z", history: [] }));
    fake.progress = progressOf({ files: 1000, log: [line(1), line(2)] });
    const { host, container } = renderWithFakeHost({ actions });
    const now = await within(container).findByRole("region", { name: "Now" });
    const details = (await within(now).findByRole("group", { name: "Scan in progress" })) as HTMLDetailsElement;
    details.open = true;
    fireEvent(details, new Event("toggle"));
    const log = () => within(within(now).getByRole("list", { name: "What the scan has seen" })).getAllByRole("listitem");
    const second = log()[0];
    expect(second.textContent).toContain("~/f2");
    // A read between Trubbish's writes finds no progress while the view still says the scan runs.
    fake.progress = null;
    host.send({ type: "changed", files: ["scan-progress.json"] });
    await new Promise((resolve) => setTimeout(resolve, 20));
    // The log keeps its last lines: the oldest drops as a new one comes.
    fake.progress = progressOf({ files: 2000, log: [line(2), line(3)] });
    host.send({ type: "changed", files: ["scan-progress.json"] });
    await within(now).findByText(/^2,000 files/);
    expect(within(now).getByRole("group", { name: "Scan in progress" })).toBe(details);
    expect(details.open).toBe(true);
    expect(log().map((one) => one.textContent)).toEqual([expect.stringContaining("~/f3"), expect.stringContaining("~/f2")]);
    expect(log()[1]).toBe(second);
  });

  it("shows a clean's progress, with Stop, under the map while it runs, in place of what can be deleted", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items }), { totals: { can_be_deleted: 170 * GIB, check_first: 3 * GIB } }));
    fake.cleaning = cleaningOf([cleaningItem("/home/me/repos/app/target", 150 * GIB, { state: "working" }), cleaningItem("/home/me/.cache/uv", 20 * GIB)]);
    const { container } = renderWithFakeHost({ actions });
    const summary = await within(container).findByRole("region", { name: "Summary" });
    const now = await within(container).findByRole("region", { name: "Now" });
    await within(now).findByText("Cleaning: 0 bytes of 170 GiB · 0 of 2 items");
    expect(within(now).getByText("~/repos/app/target")).toBeInTheDocument();
    expect(within(now).getByRole("button", { name: "Stop" })).toBeInTheDocument();
    expect(summary.textContent).not.toContain("can be deleted");
    expect(within(container).getByRole("region", { name: "Items" }).querySelector("[role=progressbar]")).toBeNull();
  });

  it("shows the first scan's progress with its details open", async () => {
    const { fake, actions } = trubbish(viewOf(null, { scanning_since: "2026-12-23T10:00:00Z" }));
    fake.progress = progressOf({ tiles: [tileOf("~/repos", 60)] });
    const { container } = renderWithFakeHost({ actions });
    expect(await within(container).findByRole("group", { name: "Scan in progress" })).toHaveAttribute("open");
    expect(within(container).getByRole("region", { name: "Disk map so far" })).toBeInTheDocument();
    expect(within(container).queryByRole("region", { name: "Disk map" })).toBeNull();
  });

  it("labels repeated names on the map so far with their folders, the whole path on hover", async () => {
    const { fake, actions } = trubbish(viewOf(null, { scanning_since: "2026-12-23T10:00:00Z" }));
    fake.progress = progressOf({
      tiles: [
        tileOf("/private/tmp/wooper-gaps-oom", 40, { children: [tileOf("/private/tmp/wooper-gaps-oom/target", 30)] }),
        tileOf("/private/tmp/review", 20, { children: [tileOf("/private/tmp/review/target", 15), tileOf("/private/tmp/review/src", 2)] }),
      ],
    });
    const { container } = renderWithFakeHost({ actions });
    const map = await within(container).findByRole("region", { name: "Disk map so far" });
    const tile = within(map).getByRole("button", { name: /^wooper-gaps-oom\/target 30\.0 GiB$/ });
    expect(within(map).getByRole("button", { name: /^review\/target 15\.0 GiB$/ })).toBeInTheDocument();
    // A name seen once keeps its short label.
    expect(within(map).getByRole("button", { name: /^src 2\.0 GiB$/ })).toBeInTheDocument();
    fireEvent.mouseOver(tile);
    expect(tile).toHaveAttribute("title", "/private/tmp/wooper-gaps-oom/target");
  });

  it("draws the map as the scan builds it, with its counts and the log of what it has seen, newest first", async () => {
    const { fake, actions } = trubbish(viewOf(null, { scanning_since: "2026-12-23T10:00:00Z" }));
    fake.progress = progressOf({
      files: 1_234_567,
      bytes: 310 * GIB,
      elapsed_seconds: 75,
      steps: [{ step: "walking", at: "2026-12-23T10:00:00Z", after_seconds: 0 }],
      current: "~/repos/app/src",
      files_per_second: 42_000,
      tiles: [
        tileOf("~/Library", 120, { children: [tileOf("~/Library/Caches", 40)], folded: 12 }),
        tileOf("~/repos", 60, { busy: true, children: [tileOf("~/repos/app", 20)] }),
        tileOf("~", 3, { rest: true, folded: 31 }),
      ],
      log: [
        { at: "2026-12-23T10:00:00Z", text: "Walking ~" },
        { at: "2026-12-23T10:01:00Z", text: "~/Library: 120 GiB, 902,114 files" },
      ],
    });
    const { container } = renderWithFakeHost({ actions });
    const live = await within(container).findByRole("group", { name: "Scan in progress" });
    const map = within(live).getByRole("region", { name: "Disk map so far" });
    expect(within(map).getByRole("button", { name: /^Caches / })).toHaveAccessibleName("Caches 40.0 GiB");
    expect(within(map).getByRole("group", { name: /^Library, 120 GiB/ })).toBeInTheDocument();
    expect(within(map).getAllByRole("button", { name: /^other 80\.0 GiB$/ })).toHaveLength(1);
    // The folder being walked: what it counted beyond the folders in it that it finished, striped.
    expect(within(map).getByRole("button", { name: /^other 40\.0 GiB · scanning… so far$/ })).toBeInTheDocument();
    expect(within(map).getByRole("button", { name: /31 smaller folders in ~/ })).toBeInTheDocument();
    // What the line above says, files and bytes so far, isn't said again here.
    expect(within(live).getByText(/^42,000 files\/s · in ~\/repos\/app\/src · walking 1 min 1\d s$/)).toBeInTheDocument();
    const lines = within(within(live).getByRole("list", { name: "What the scan has seen" })).getAllByRole("listitem");
    expect(lines.map((line) => line.textContent?.replace(line.querySelector("time")!.textContent!, "").trim())).toEqual(["~/Library: 120 GiB, 902,114 files", "Walking ~"]);
    // Each line's time is local, as the page writes times elsewhere.
    expect(lines[1].querySelector("time")?.textContent).toBe(new Date("2026-12-23T10:00:00Z").toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit", second: "2-digit" }));
  });

  it("gives what can be deleted and what to check first, and charts free space alone", async () => {
    const line = (at: string, used: number, deletable: number) => ({ at, free: 926 * GIB - used, used, can_be_deleted: deletable, check_first: 0 });
    const history = [line("2026-12-01T06:00:00Z", 550 * GIB, 120 * GIB), line("2026-12-23T09:56:24Z", 568 * GIB, 150 * GIB)];
    const { actions } = trubbish(viewOf(scanOf([home]), { totals: { can_be_deleted: 150 * GIB, check_first: 13.9 * GIB }, history }));
    const { container } = renderWithFakeHost({ actions });
    const summary = await within(container).findByRole("region", { name: "Summary" });
    expect(summary.textContent).toContain("150 GiB can be deleted · 13.9 GiB to check first");
    // The chart is behind Last 30 days, closed until opened.
    const days = within(container).getByText("Last 30 days").closest("details")!;
    expect(days).not.toHaveAttribute("open");
    expect((await within(days).findAllByText("Free space, last 30 days")).length).toBeGreaterThan(0);
    expect(days.textContent).toContain(`358 GiB free, −18.0 GiB since ${shortTime("2026-12-01T06:00:00Z")}.`);
    expect(days.querySelector("svg")).not.toBeNull();
  });

  it("charts free space by when each scan finished, on a time axis Ditto labels in local time", () => {
    const line = (at: string, free: number) => ({ at, free, used: 926 * GIB - free, can_be_deleted: 0, check_first: 0 });
    const now = new Date("2026-12-23T12:00:00Z");
    const today = historyView([line("2026-12-23T09:52:00Z", 70 * GIB), line("2026-12-23T10:30:00Z", 72 * GIB)], now);
    expect(today.title).toBe(`Free space since ${shortTime("2026-12-23T09:52:00Z", now)}`);
    expect(today.data.x).toEqual({ label: "scan finished", kind: "time" });
    expect(today.data.lines.map((line) => line.id)).toEqual(["free"]);
    expect(today.data.lines[0].points).toEqual([
      ["2026-12-23T09:52:00Z", 70],
      ["2026-12-23T10:30:00Z", 72],
    ]);
    const month = historyView([line("2026-12-01T10:30:00Z", 90 * GIB), line("2026-12-23T10:30:00Z", 70 * GIB)], now);
    expect(month.title).toBe("Free space, last 30 days");
    expect(month.data.lines[0].points[0]).toEqual(["2026-12-01T10:30:00Z", 90]);
  });

  it("draws no chart from a single scan", async () => {
    const { actions } = trubbish(viewOf(scanOf([home]), { history: [{ at: "2026-12-23T09:56:24Z", free: GIB, used: GIB, can_be_deleted: 0, check_first: 0 }] }));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Summary" });
    expect(within(container).queryAllByText(/^Free space/)).toEqual([]);
    expect(within(container).queryByText("Last 30 days")).toBeNull();
  });

  it("names the folders it couldn't read and how to let it, under the map", async () => {
    const { actions } = trubbish(viewOf(scanOf([home])));
    const { container } = renderWithFakeHost({ actions });
    const map = await within(container).findByRole("region", { name: "Disk map" });
    const why = within(map).getByText(/1 folder is Not readable, so their sizes are left out\./);
    // One line; why, and how to let it, behind Why?.
    const notice = why.closest("details")!;
    expect(notice).not.toHaveAttribute("open");
    expect(within(notice).getByText("Why?")).toBeInTheDocument();
    expect(notice.textContent).toContain("Full Disk Access");
  });
});

describe("the size list", () => {
  it("lists each root open, largest first, with its own size beside its size on disk", async () => {
    const { actions } = trubbish(viewOf(scanOf([home, temporary])));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByText("/home/me");
    const sizes = within(container).getByRole("region", { name: "What uses the disk" });
    const titles = within(sizes)
      .getAllByRole("button")
      .map((button) => button.querySelector(".pt-list-row-title, [class*=title]")?.textContent ?? button.textContent);
    expect(titles.map((title) => title?.split(/\d/)[0])).toEqual(["/home/me", "repos", "Pictures", "/private/tmp", "worktree"]);
    expect(row(container, "repos").textContent).toContain("2.0 GiB of its own · 2.3 GiB on disk");
    expect(row(container, "Pictures").textContent).toContain("Not readable");
    expect(row(container, "Pictures").textContent).not.toContain("of its own");
    expect(row(container, "/home/me")).toHaveAttribute("aria-expanded", "true");
    expect(row(container, "repos")).toHaveAttribute("aria-expanded", "false");
  });

  it("opens a folder to show what's in it, and the smaller items counted in it", async () => {
    const { actions } = trubbish(viewOf(scanOf([home])));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByText("/home/me");
    fireEvent.click(row(container, "repos"));
    await waitFor(() => row(container, "app"));
    fireEvent.click(row(container, "app"));
    // A pnpm node_modules: its clones take 332 MiB on disk, and deleting it frees 34.5 MiB.
    expect((await waitFor(() => row(container, "node_modules"))).textContent).toContain("34.5 MiB of its own · 332.0 MiB on disk · 16,216 files");
    // /home/me holds 68 MiB in files under 100 MiB each beyond repos.
    expect(container.textContent).toContain(`Smaller items, each under 100.0 MiB: 68.0 MiB of their own · 70.0 MiB on disk`);
    fireEvent.click(row(container, "repos"));
    await waitFor(() => expect(within(within(container).getByRole("region", { name: "What uses the disk" })).queryByRole("button", { name: /^app/ })).toBeNull());
  });

  it("reads the newest scan again when Prompting Time says Trubbish's files changed", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home])));
    const { host, container } = renderWithFakeHost({ actions });
    await within(container).findByText("/home/me");
    const before = fake.views;
    fake.current = viewOf(scanOf([temporary], { space: { total: 926 * GIB, free: 120 * GIB } }));
    host.send({ type: "changed", files: ["scans/2026-12-23T12-00-00Z.json"] });
    await within(container).findByText("/private/tmp");
    expect(fake.views).toBe(before + 1);
    expect(container.textContent).toContain("120 GiB free");
    expect(within(container).queryByText("/home/me")).toBeNull();
  });
});

describe("the items", () => {
  const region = (container: HTMLElement) => within(container).getByRole("region", { name: "Items" });
  /** Each row's text, its name then its meta line. */
  const titles = (container: HTMLElement) =>
    within(region(container))
      .queryAllByRole("button")
      .filter((button) => button.hasAttribute("aria-expanded"))
      .map((button) => button.textContent ?? "");
  const show = (container: HTMLElement, view: string) => fireEvent.change(within(region(container)).getByLabelText("Show"), { target: { value: view } });
  const check = (container: HTMLElement, name: string) => fireEvent.click(within(region(container)).getByRole("checkbox", { name }));
  const selection = (container: HTMLElement) => region(container).querySelector(".pt-selectable-summary")?.textContent;

  it("shows Can be deleted first, each row with its path from ~, its size, its kind, and why", async () => {
    const { actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    const list = await within(container).findByRole("region", { name: "Items" });
    const views = within(list).getByLabelText("Show") as HTMLSelectElement;
    expect(views.value).toBe("can_be_deleted");
    expect([...views.options].map((option) => option.text)).toEqual(["Can be deleted · 2", "Check first · 1", "Unused · 3", "Temporary · 3", "Written recently · 0", "In use or kept · 2"]);
    expect(list.textContent).toContain("2 items · frees 170 GiB");
    const rows = titles(container);
    expect(rows).toHaveLength(2);
    const target = within(list).getByRole("button", { name: /^~\/repos\/app\/target/ });
    expect(target.querySelector(".t-size")?.textContent).toBe("150 GiB");
    // The view says the verdict, so the row doesn't repeat it.
    expect(target.querySelector(".pt-list-row-meta")?.textContent).toBe("Rust build output · cargo build makes it again");
    expect(target.closest(".t-item")).toHaveAttribute("title", "/home/me/repos/app/target");
    expect(list.textContent).toContain("Docker's items live in Docker's own disk image");
  });

  it("says how much each item grew since yesterday", async () => {
    const since = "2026-12-22T09:50:00Z";
    const changed = [
      item("/home/me/repos/app/target", { private: 150 * GIB, change: { since, was: 132 * GIB } }),
      item("/home/me/repos/new/target", { change: { since, was: null } }),
      item("/home/me/repos/same/target", { change: { since, was: 2 * GIB } }),
    ];
    const { container } = renderWithFakeHost({ actions: trubbish(viewOf(scanOf([home], { items: changed }))).actions });
    await within(container).findByRole("region", { name: "Items" });
    const rows = titles(container);
    expect(rows.find((row) => row.startsWith("~/repos/app/target"))).toContain("Rust build output · +18.0 GiB since yesterday · cargo build");
    expect(rows.find((row) => row.startsWith("~/repos/new/target"))).toContain("not listed yesterday");
    expect(rows.find((row) => row.startsWith("~/repos/same/target"))).not.toContain("yesterday");
  });

  it("counts an item inside another of a view once in the view's total", async () => {
    const nested = [
      item("/home/me/repos/wt", { kind: "git-worktree", private: 10 * GIB, temporary: false, verdict: { is: "check_first" } }),
      item("/home/me/repos/wt/target", { private: 8 * GIB }),
      item("/home/me/repos/wt-old/target", { private: GIB }),
    ];
    const { container } = renderWithFakeHost({ actions: trubbish(viewOf(scanOf([home], { items: nested }))).actions });
    await within(container).findByRole("region", { name: "Items" });
    show(container, "unused");
    await waitFor(() => expect(region(container).textContent).toContain("3 items · frees 11.0 GiB"));
  });

  it("filters one list by view, so an item can show in several, and offers only what nothing uses", async () => {
    const { actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    show(container, "temporary");
    await waitFor(() => expect(titles(container)).toHaveLength(3));
    expect(titles(container).find((row) => row.startsWith("~/repos/busy/target"))).toContain("In use: cargo (process 41) works in its project");
    // A view that mixes verdicts marks each offered row with its own.
    expect(within(region(container)).getByRole("button", { name: /^~\/repos\/app\/target/ }).querySelector(".t-chip")?.textContent).toBe("Can be deleted");
    expect(region(container).textContent).toContain("2 items · frees 170 GiB · 1 in use or kept, 2.0 GiB");
    // The item cargo works in is listed after the others, with no checkbox.
    expect(within(region(container)).getAllByRole("checkbox").filter((box) => box.getAttribute("aria-label") !== "Select all shown").map((box) => box.getAttribute("aria-label"))).toEqual(["/home/me/repos/app/target", "Docker volume aaaa"]);
    expect(within(within(container).getByRole("region", { name: "In use or kept" })).getByRole("button").textContent).toMatch(/^~\/repos\/busy\/target/);
    show(container, "check_first");
    await waitFor(() => expect(titles(container)).toHaveLength(1));
    expect(titles(container)[0]).toContain("Git worktree · a checkout holds notes and files git doesn't track");
    expect(titles(container)[0]).not.toContain("Check first");
  });

  it("keeps checked rows checked in every view, and counts those the view leaves out", async () => {
    const { actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    expect(selection(container)).toBe("0 selected");
    check(container, "/home/me/repos/app/target");
    await waitFor(() => expect(selection(container)).toBe("1 selected · frees 150 GiB"));
    show(container, "check_first");
    await waitFor(() => expect(selection(container)).toBe("1 selected · frees 150 GiB · 1 not shown"));
    check(container, "/home/me/repos/app-merged");
    await waitFor(() => expect(selection(container)).toBe("2 selected · frees 153 GiB · 1 not shown"));
    show(container, "unused");
    await waitFor(() => expect(selection(container)).toBe("2 selected · frees 153 GiB"));
    expect(within(region(container)).getByRole("checkbox", { name: "/home/me/repos/app/target" })).toBeChecked();
    expect(within(region(container)).getByRole("checkbox", { name: "/home/me/repos/app-merged" })).toBeChecked();
    expect(within(region(container)).getByRole("checkbox", { name: "Docker volume aaaa" })).not.toBeChecked();
  });

  it("keeps Clean on one header line with the selection's words, which give way first, and the Show filter whole", async () => {
    const { actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    check(container, "/home/me/repos/app/target");
    const clean = await within(region(container)).findByRole("button", { name: "Clean 1 item" });
    const head = clean.parentElement!;
    // The header holds only the select-all box, the filter, the words, and Clean, in that order.
    expect([...head.children].map((child) => child.className)).toEqual(["pt-selectable-check", "pt-selectable-toolbar", "pt-selectable-summary", "pt-button"]);
    expect(within(head).getByLabelText("Show")).toBeInTheDocument();
    // The header doesn't wrap, Clean doesn't shrink, and the words cut with an ellipsis.
    const rule = (selector: string) => new RegExp(`${selector.replace(/[.>]/g, "\\$&")} \\{[^}]*`).exec(appCss)?.[0] ?? "";
    expect(rule(".t-items .pt-selectable-head")).toContain("flex-wrap: nowrap");
    expect(rule(".t-items .pt-selectable-head > .pt-button")).toContain("flex: none");
    expect(rule(".t-items .pt-selectable-summary")).toContain("text-overflow: ellipsis");
    // The filter's select and Ditto's box around it both narrow, so neither draws over Clean.
    expect(appCss).toMatch(/\.t-items \.pt-selectable-toolbar \.pt-select,\s*\.t-items \.pt-selectable-toolbar \.pt-select-input \{[^}]*min-inline-size: 0;/);
    // Too narrow for the filter's words beside Clean (a 360-pixel pane), the filter takes the first
    // line whole rather than cutting "Can be deleted", and the box, the words, and Clean the second.
    expect(rule(".t-items")).toContain("container: t-items / inline-size");
    const narrow = /@container t-items \(max-width: 400px\) \{([\s\S]*?)\n\}/.exec(appCss)?.[1] ?? "";
    expect(narrow).toMatch(/\.t-items \.pt-selectable-head \{\s*flex-wrap: wrap;/);
    expect(narrow).toMatch(/\.t-items \.pt-selectable-toolbar \{\s*order: -1;\s*flex: 1 0 100%;/);
  });

  it("totals the selection with an item inside another counted once", async () => {
    const nested = [
      item("/home/me/repos/wt", { kind: "git-worktree", private: 10 * GIB, temporary: false, verdict: { is: "check_first" } }),
      item("/home/me/repos/wt/target", { private: 8 * GIB }),
    ];
    const { container } = renderWithFakeHost({ actions: trubbish(viewOf(scanOf([home], { items: nested }))).actions });
    await within(container).findByRole("region", { name: "Items" });
    show(container, "unused");
    await waitFor(() => expect(titles(container)).toHaveLength(2));
    fireEvent.click(within(region(container)).getByRole("checkbox", { name: "Select all shown" }));
    await waitFor(() => expect(selection(container)).toBe("2 selected · frees 10.0 GiB"));
  });

  it("drops a checked item from the selection once a scan finds it in use", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const { host, container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    check(container, "/home/me/repos/app/target");
    await waitFor(() => expect(selection(container)).toBe("1 selected · frees 150 GiB"));
    check(container, "Docker volume aaaa");
    await waitFor(() => expect(selection(container)).toBe("2 selected · frees 170 GiB"));
    const busy = items.map((one) => (one.id === "/home/me/repos/app/target" ? { ...one, verdict: { is: "in_use" as const, reasons: ["cargo (process 7) works in its project"] } } : one));
    fake.current = viewOf(scanOf([home], { items: busy }));
    host.send({ type: "changed", files: ["scans/2026-12-23T12-00-00Z.json"] });
    await waitFor(() => expect(selection(container)).toBe("1 selected · frees 20.0 GiB"));
  });

  it("Clean asks Prompting Time to confirm the checked items, and a cancel changes nothing", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    let answer = false;
    const asked: string[][] = [];
    const { container } = renderWithFakeHost({ actions, confirmActions: ["clean"], confirm: (_, args) => (asked.push(args), answer) });
    await within(container).findByRole("region", { name: "Items" });
    check(container, "Docker volume aaaa");
    await waitFor(() => expect(selection(container)).toBe("1 selected · frees 20.0 GiB"));
    check(container, "/home/me/repos/app/target");
    const clean = await within(region(container)).findByRole("button", { name: "Clean 2 items" });
    fireEvent.click(clean);
    await waitFor(() => expect(asked).toHaveLength(1));
    expect(asked[0]).toEqual(["/home/me/repos/app/target", `docker:volume:${"a".repeat(64)}`]);
    expect(fake.cleaned).toEqual([]);
    expect(within(container).queryByRole("alert")).toBeNull();
    answer = true;
    await waitFor(() => expect(clean).toBeEnabled());
    fireEvent.click(clean);
    await waitFor(() => expect(fake.cleaned).toEqual([["/home/me/repos/app/target", `docker:volume:${"a".repeat(64)}`]]));
  });

  it("shows the clean's item, real progress, and Stop; a row leaves once its item is gone; the rest stay selected", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const { host, container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    check(container, "/home/me/repos/app/target");
    await waitFor(() => expect(selection(container)).toBe("1 selected · frees 150 GiB"));
    check(container, "Docker volume aaaa");
    await waitFor(() => expect(selection(container)).toBe("2 selected · frees 170 GiB"));
    fake.cleaning = cleaningOf([
      cleaningItem("/home/me/repos/app/target", 150 * GIB, { state: "working", step: "Deleting", done: 61.5 * GIB, total: 150 * GIB }),
      cleaningItem(`docker:volume:${"a".repeat(64)}`, 20 * GIB, { name: "Docker volume aaaa" }),
    ]);
    host.send({ type: "changed", files: ["clean/progress.json"] });
    const top = await within(container).findByRole("region", { name: "Now" });
    expect(top.textContent).toContain("Cleaning: 0 bytes of 170 GiB · 0 of 2 items");
    expect(top.querySelector(".t-now-what")?.textContent).toBe("Nowdeleting ~/repos/app/target · 41%");
    expect(within(region(container)).getByRole("button", { name: "Cleaning…" })).toBeDisabled();
    // The disk map's tile for it is striped with how far it is.
    const busy = container.querySelector("[data-busy]");
    expect(busy?.getAttribute("aria-label")).toMatch(/^app\/target .* · Deleting… 41%, /);

    fireEvent.click(within(top).getByRole("button", { name: "Stop" }));
    await waitFor(() => expect(fake.stops).toBe(1));

    fake.cleaning = cleaningOf(
      [cleaningItem("/home/me/repos/app/target", 150 * GIB, { state: "deleted" }), cleaningItem(`docker:volume:${"a".repeat(64)}`, 20 * GIB, { name: "Docker volume aaaa" })],
      { finished_at: "2026-12-23T10:05:00Z", free_before: 358 * GIB, free_after: 507 * GIB },
    );
    host.send({ type: "changed", files: ["clean/progress.json"] });
    await within(top).findByText("Deleted 150 GiB · Freed 149 GiB");
    const summary = top.querySelector(".t-clean-summary")!;
    expect(summary.textContent).toContain("1 deleted · 1 not cleaned, still selected");
    // Free space before and after, and each item that went with its size.
    expect(summary.textContent).toContain("Free space 358 GiB → 507 GiB");
    const went = within(summary as HTMLElement).getByRole("list", { name: "What went" });
    expect(within(went).getAllByRole("listitem").map((line) => line.textContent)).toEqual(["~/repos/app/target — deleted, 150 GiB"]);
    // Trubbish took what went out of the last scan rather than scanning again.
    expect(summary.textContent).toContain("other sizes are from the last scan, until Scan now");
    expect(titles(container).some((row) => row.startsWith("~/repos/app/target"))).toBe(false);
    await waitFor(() => expect(selection(container)).toBe("1 selected · frees 20.0 GiB"));
    fireEvent.click(within(top).getByRole("button", { name: "Dismiss" }));
    await waitFor(() => expect(fake.dismissed).toBe(1));
  });

  it("counts what became of the items first, then each skip or failure on a line, its whole reason behind Details", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    fake.cleaning = cleaningOf(
      [
        cleaningItem("/home/me/repos/app/target", 150 * GIB, { state: "skipped", says: "cargo (process 41) works in its project" }),
        cleaningItem("/home/me/.codex/sessions/2025/01", 6 * GIB, { state: "trashed", to_trash: true }),
        cleaningItem("/home/me/repos/old/target", 2 * GIB, { state: "failed", says: "permission denied on …/target/debug" }),
        cleaningItem("/home/me/repos/tool/target", 2 * GIB, {
          state: "failed",
          says: "/usr/local/bin/cargo failed (exit status: 101): error: process didn't exit successfully\n--- stderr\nsccache: error: Operation not permitted",
        }),
      ],
      { finished_at: "2026-12-23T10:05:00Z", free_before: 358 * GIB, free_after: 358 * GIB },
    );
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByText("Deleted 0 bytes · Moved to Trash 6.0 GiB · Freed 0 bytes");
    const words = container.querySelector<HTMLElement>(".t-clean-summary")!;
    expect(words.textContent).toContain("1 moved to the Trash · 2 failed · 1 skipped");
    const lines = within(within(words).getByRole("list", { name: "Kept and why" })).getAllByRole("listitem");
    expect(lines.map((line) => line.firstChild?.textContent + (line.childNodes[1]?.textContent ?? "") + (line.childNodes[2]?.textContent ?? ""))).toEqual([
      "~/repos/app/target — skipped: cargo (process 41) works in its project",
      "~/repos/old/target — failed: permission denied on …/target/debug",
      "~/repos/tool/target — failed: cargo failed (exit 101)",
    ]);
    expect(lines[0].querySelector("details")).toBeNull();
    const details = lines[2].querySelector("details")!;
    expect(details).not.toHaveAttribute("open");
    expect(details.textContent).toContain("sccache: error: Operation not permitted");
  });

  it("keeps a skip's Details open, and what went, as the clean's progress is read again", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    fake.cleaning = cleaningOf(
      [
        cleaningItem("/home/me/.cache/uv", 20 * GIB, { state: "deleted" }),
        cleaningItem("/home/me/repos/tool/target", 2 * GIB, { state: "failed", says: "/usr/local/bin/cargo failed (exit status: 101): error\n--- stderr\nsccache: error" }),
      ],
      { finished_at: "2026-12-23T10:05:00Z", free_before: 358 * GIB, free_after: 378 * GIB },
    );
    const { host, container } = renderWithFakeHost({ actions });
    await within(container).findByRole("list", { name: "Kept and why" });
    const summary = container.querySelector<HTMLElement>(".t-clean-summary")!;
    const details = within(summary).getByRole("list", { name: "Kept and why" }).querySelector("details")!;
    details.open = true;
    const went = within(within(summary).getByRole("list", { name: "What went" })).getByRole("listitem");
    for (let read = 1; read <= 3; read++) {
      fake.cleaning = { ...fake.cleaning!, free_after: (378 + read) * GIB };
      host.send({ type: "changed", files: ["clean/progress.json"] });
      await within(container).findByText(new RegExp(`Free space 358 GiB → ${378 + read} GiB`));
    }
    expect(within(summary).getByRole("list", { name: "Kept and why" }).querySelector("details")).toBe(details);
    expect(details.open).toBe(true);
    expect(within(within(summary).getByRole("list", { name: "What went" })).getByRole("listitem")).toBe(went);
  });

  it("opens a row to its checks, and Keep sends the reason", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    fireEvent.click(within(region(container)).getByRole("button", { name: /^~\/repos\/app\/target/ }));
    const checks = await within(container).findByRole("list", { name: "Checks" });
    expect(checks.textContent).toContain("Unused · last written 5 days ago");
    const keep = within(container).getByRole("button", { name: "Keep" });
    expect(keep).toBeDisabled();
    fireEvent.input(within(container).getByLabelText("Why keep it"), { target: { value: "benchmark baseline" } });
    await waitFor(() => expect(keep).toBeEnabled());
    fireEvent.click(keep);
    await waitFor(() => expect(fake.kept).toEqual([["/home/me/repos/app/target", "--why=benchmark baseline"]]));
  });

  it("sends a Keep reason that starts with a dash as one argument", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    fireEvent.click(within(region(container)).getByRole("button", { name: /^~\/repos\/app\/target/ }));
    fireEvent.input(await within(container).findByLabelText("Why keep it"), { target: { value: "- scratch for PR 12" } });
    const keep = within(container).getByRole("button", { name: "Keep" });
    await waitFor(() => expect(keep).toBeEnabled());
    fireEvent.click(keep);
    await waitFor(() => expect(fake.kept).toEqual([["/home/me/repos/app/target", "--why=- scratch for PR 12"]]));
  });

  it("shows what's in use or kept with why and no list to select from, and Stop keeping takes an item off the Keep list", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    show(container, "in_use");
    await waitFor(() => expect(titles(container)).toHaveLength(2));
    expect(within(region(container)).getByRole("status").textContent).toBe("2 items in use or kept, 4.0 GiB");
    expect(within(region(container)).queryByRole("checkbox")).toBeNull();
    expect(within(region(container)).queryByRole("button", { name: /^Clean/ })).toBeNull();
    const kept = titles(container).find((row) => row.startsWith("/private/tmp/review"));
    expect(kept).toContain("Kept: another session reviews here");
    fireEvent.click(within(region(container)).getByRole("button", { name: /^\/private\/tmp\/review/ }));
    fireEvent.click(await within(region(container)).findByRole("button", { name: "Stop keeping" }));
    await waitFor(() => expect(fake.unkept).toEqual([["/private/tmp/review"]]));
  });

  it("shows an item only a recent write holds back under Written recently, with when it's offered, and not under In use", async () => {
    const offered_from = Date.parse("2026-12-23T20:30:00Z") / 1000;
    const reason = "written 10 h ago; wait until it's 24 h old, or lower the Written recently setting";
    const recent = [...items, item("/home/me/repos/hosted/target", { verdict: { is: "in_use", reasons: [reason] }, written_recently: { offered_from, hours: 24 } })];
    const { container } = renderWithFakeHost({ actions: trubbish(viewOf(scanOf([home], { items: recent }))).actions });
    await within(container).findByRole("region", { name: "Items" });
    show(container, "written_recently");
    await waitFor(() => expect(titles(container)).toHaveLength(1));
    const after = shortTime(new Date(offered_from * 1000).toISOString());
    expect(titles(container)[0]).toContain(`Written recently, offered after ${after}: ${reason}`);
    show(container, "in_use");
    await waitFor(() => expect(titles(container)).toHaveLength(2));
    expect(titles(container).some((row) => row.startsWith("/home/me/repos/hosted"))).toBe(false);
  });

  it("offers build output a recent write makes Check first: listed under Written recently, saying what cleaning it costs, and selectable", async () => {
    const cost = "written 1 h ago — something may still be building here; cleaning means the next build starts from scratch";
    const id = "/home/me/repos/hosted/target";
    const hosted = item(id, {
      private: 161 * GIB,
      verdict: { is: "check_first" },
      written_recently: { offered_from: Date.parse("2026-12-23T20:30:00Z") / 1000, hours: 24 },
      checks: [
        { check: "processes", in_use: false, says: "no process works in it or holds a file in it" },
        { check: "recent_writes", in_use: true, says: cost },
      ],
    });
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items: [...items, hosted] })));
    const { container } = renderWithFakeHost({ actions, confirmActions: ["clean"], confirm: () => true });
    await within(container).findByRole("region", { name: "Items" });
    show(container, "written_recently");
    await waitFor(() => expect(titles(container)).toHaveLength(1));
    expect(titles(container)[0]).toContain(`Check first · written recently: ${cost}`);
    show(container, "unused");
    await waitFor(() => expect(within(region(container)).getByRole("checkbox", { name: id })).toBeInTheDocument());
    const row = titles(container).find((title) => title.startsWith("~/repos/hosted/target"));
    expect(row).toContain("Check first · written recently");
    show(container, "written_recently");
    check(container, id);
    await waitFor(() => expect(selection(container)).toBe("1 selected · frees 161 GiB"));
    fireEvent.click(within(region(container)).getByRole("button", { name: "Clean 1 item" }));
    await waitFor(() => expect(fake.cleaned).toEqual([[id]]));
  });
});

describe("an item's folders", () => {
  const region = (container: HTMLElement) => within(container).getByRole("region", { name: "Items" });
  const show = (container: HTMLElement, view: string) => fireEvent.change(within(region(container)).getByLabelText("Show"), { target: { value: view } });
  const now = Date.now() / 1000;
  const recent = "written 11 h ago; wait until it's 24 h old, or lower the Written recently setting";
  const target = "/home/me/repos/hosted/target";
  const folder = (path: string, gib: number, modified: number, verdict: TreeNode["verdict"], children: TreeNode[] = []): TreeNode => ({
    path,
    name: path.slice(path.lastIndexOf("/") + 1),
    kind: "folder",
    private: gib * GIB,
    blocks: gib * GIB,
    files: 100,
    modified,
    verdict,
    written_recently: verdict?.is === "in_use" ? { offered_from: now + 13 * 3600, hours: 24 } : null,
    old_files: null,
    children,
  });
  /** `hosted/target`, written 11 h ago in `debug`, its `release` 3 weeks old. */
  const tree: ItemTreeResponse = {
    format: 1,
    id: target,
    whole_only: null,
    tree: folder(target, 161, now - 11 * 3600, null, [
      folder(`${target}/debug`, 159, now - 11 * 3600, { is: "in_use", reasons: [recent] }, [folder(`${target}/debug/deps`, 128, now - 11 * 3600, { is: "in_use", reasons: [recent] })]),
      folder(`${target}/release`, 2, now - 21 * 86_400, { is: "can_be_deleted" }, [folder(`${target}/release/deps`, 1.5, now - 21 * 86_400, { is: "can_be_deleted" })]),
    ]),
  };
  const hosted = item(target, {
    private: 161 * GIB,
    verdict: { is: "in_use", reasons: [recent, `holds debug, which is in use: ${recent}`] },
    written_recently: { offered_from: now + 13 * 3600, hours: 24 },
  });
  /** The page, its list on Written recently with `hosted/target`'s row open to its folders. */
  async function opened(withItem: Item = hosted, withTree: ItemTreeResponse = tree) {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items: [...items, withItem] })));
    fake.trees[target] = withTree;
    const rendered = renderWithFakeHost({ actions, confirmActions: ["clean"], confirm: () => true });
    await within(rendered.container).findByRole("region", { name: "Items" });
    show(rendered.container, "written_recently");
    fireEvent.click(await within(region(rendered.container)).findByRole("button", { name: /^~\/repos\/hosted\/target/ }));
    const folders = await within(rendered.container).findByRole("region", { name: "What's in it" });
    await within(folders).findByRole("button", { name: /^debug/ });
    return { ...rendered, fake, folders };
  }
  const rowOf = (folders: HTMLElement, name: string) => within(folders).getByRole("button", { name: new RegExp(`^${name}`) });

  it("opens an item's row to its folders, each with its size, last write, and verdict, and a checkbox only on what can go", async () => {
    const { folders } = await opened();
    expect(rowOf(folders, "debug").textContent).toContain("Written recently");
    expect(rowOf(folders, "debug").textContent).toContain(`written 11 h ago · ${recent}`);
    expect(rowOf(folders, "release").textContent).toContain("Can be deleted");
    expect(rowOf(folders, "release").textContent).toContain("2.0 GiB");
    expect(rowOf(folders, "release").textContent).toContain("written 3 weeks ago");
    expect(within(folders).getAllByRole("checkbox").map((box) => box.getAttribute("aria-label"))).toEqual([`Select ${target}/release`]);
  });

  it("offers a folder a recent write makes Check first, with its chip and what cleaning it costs", async () => {
    const checkFirst = structuredClone(tree);
    const debug = checkFirst.tree!.children[0];
    debug.verdict = { is: "check_first" };
    debug.written_recently = { offered_from: now + 13 * 3600, hours: 24 };
    const { folders } = await opened({ ...hosted, verdict: { is: "check_first" } }, checkFirst);
    expect(rowOf(folders, "debug").textContent).toContain("Check first · written recently");
    expect(rowOf(folders, "debug").textContent).toContain("something may still be building here; cleaning means the next build starts from scratch");
    expect(within(folders).getByRole("checkbox", { name: `Select ${target}/debug` })).toBeInTheDocument();
  });

  it("opens a folder in it, at any depth", async () => {
    const { folders } = await opened();
    expect(within(folders).queryByRole("button", { name: /^deps/ })).toBeNull();
    fireEvent.click(rowOf(folders, "debug"));
    fireEvent.click(rowOf(folders, "release"));
    await waitFor(() => expect(within(folders).getAllByRole("button", { name: /^deps/ })).toHaveLength(2));
    expect(within(folders).getByRole("checkbox", { name: `Select ${target}/release/deps` })).toBeInTheDocument();
  });

  it("selects a folder, counts it once with one in it, and cleans the checked items and folders", async () => {
    const { fake, container, folders } = await opened();
    fireEvent.click(rowOf(folders, "release"));
    const deps = await within(folders).findByRole("checkbox", { name: `Select ${target}/release/deps` });
    fireEvent.click(deps);
    await waitFor(() => expect(within(region(container)).getByText(/selected · frees/).textContent).toBe("1 item selected · frees 1.5 GiB"));
    fireEvent.click(within(folders).getByRole("checkbox", { name: `Select ${target}/release` }));
    // release/deps goes with release, so it leaves the selection rather than being held there unseen.
    await waitFor(() => expect(within(region(container)).getByText(/selected · frees/).textContent).toBe("1 item selected · frees 2.0 GiB"));
    // A folder in a checked one goes with it.
    expect(deps).toBeChecked();
    expect(deps).toBeDisabled();
    show(container, "can_be_deleted");
    fireEvent.click(await within(region(container)).findByRole("checkbox", { name: "/home/me/repos/app/target" }));
    await waitFor(() => expect(region(container).querySelector(".pt-selectable-summary")?.textContent).toBe("2 selected · frees 152 GiB · 1 not shown"));
    fireEvent.click(within(region(container)).getByRole("button", { name: "Clean 2 items" }));
    await waitFor(() => expect(fake.cleaned).toEqual([["/home/me/repos/app/target", `${target}/release`]]));
  });

  it("in an offered item's row, checks only the folder", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const app = "/home/me/repos/app/target";
    fake.trees[app] = { ...tree, id: app, tree: { ...tree.tree!, path: app, children: [{ ...tree.tree!.children[1], path: `${app}/release`, children: [] }] } };
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    fireEvent.click(within(region(container)).getByRole("button", { name: /^~\/repos\/app\/target/ }));
    fireEvent.click(await within(region(container)).findByRole("checkbox", { name: `Select ${app}/release` }));
    await waitFor(() => expect(region(container).querySelector(".pt-selectable-summary")?.textContent).toBe("1 selected · frees 2.0 GiB · 1 not shown"));
    expect(within(region(container)).getByRole("checkbox", { name: app })).not.toBeChecked();
  });

  it("drops a checked folder from the selection once its whole item is checked, and cleans the item alone", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const app = "/home/me/repos/app/target";
    fake.trees[app] = { ...tree, id: app, tree: { ...tree.tree!, path: app, children: [{ ...tree.tree!.children[1], path: `${app}/release`, children: [] }] } };
    const { container } = renderWithFakeHost({ actions, confirmActions: ["clean"], confirm: () => true });
    await within(container).findByRole("region", { name: "Items" });
    fireEvent.click(within(region(container)).getByRole("button", { name: /^~\/repos\/app\/target/ }));
    fireEvent.click(await within(region(container)).findByRole("checkbox", { name: `Select ${app}/release` }));
    await waitFor(() => expect(region(container).querySelector(".pt-selectable-summary")?.textContent).toBe("1 selected · frees 2.0 GiB · 1 not shown"));
    fireEvent.click(within(region(container)).getByRole("checkbox", { name: app }));
    await waitFor(() => expect(region(container).querySelector(".pt-selectable-summary")?.textContent).toMatch(/^1 selected · frees 150 GiB/));
    expect(within(region(container)).getByRole("checkbox", { name: `Select ${app}/release` })).toBeDisabled();
    fireEvent.click(within(region(container)).getByRole("button", { name: "Clean 1 item" }));
    await waitFor(() => expect(fake.cleaned).toEqual([[app]]));
  });

  it("checks a folder of an item inside a checked item, which goes with its own item alone", async () => {
    const wt = "/home/me/repos/wt";
    const app = `${wt}/target`;
    const nested = [
      item(wt, { kind: "git-worktree", private: 10 * GIB, temporary: false, verdict: { is: "check_first" } }),
      item(app, { private: 8 * GIB }),
    ];
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items: nested })));
    fake.trees[app] = { ...tree, id: app, tree: { ...tree.tree!, path: app, children: [{ ...tree.tree!.children[1], path: `${app}/release`, children: [] }] } };
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    show(container, "unused");
    fireEvent.click(await within(region(container)).findByRole("checkbox", { name: wt }));
    await waitFor(() => expect(region(container).querySelector(".pt-selectable-summary")?.textContent).toMatch(/^1 selected/));
    fireEvent.click(await within(region(container)).findByRole("button", { name: /^~\/repos\/wt\/target/ }));
    const release = await within(region(container)).findByRole("checkbox", { name: `Select ${app}/release` });
    expect(release).toBeEnabled();
    fireEvent.click(release);
    await waitFor(() => expect(region(container).querySelector(".pt-selectable-summary")?.textContent).toMatch(/^2 selected/));
    expect(release).toBeChecked();
  });

  it("offers to clean only the old files of what a recent write holds back, counting what that frees, and cleans them", async () => {
    const withOld = { ...hosted, old_files: { private: 120 * GIB, files: 400_000 } };
    const oldTree = structuredClone(tree);
    oldTree.tree!.children[0].children[0].old_files = { private: 100 * GIB, files: 300_000 };
    const { fake, container, folders } = await opened(withOld, oldTree);
    const whole = within(region(container)).getByRole("checkbox", { name: `Clean old files in ${target}` });
    expect(whole.closest("label")?.textContent).toBe("Clean old files (frees ~120 GiB, keeps 41.0 GiB written in the last 24 h)");
    fireEvent.click(whole);
    await waitFor(() => expect(within(region(container)).getByText(/selected · frees/).textContent).toBe("1 item selected · frees 120 GiB"));
    fireEvent.click(rowOf(folders, "debug"));
    const deps = await within(folders).findByRole("checkbox", { name: `Clean old files in ${target}/debug/deps` });
    expect(deps.closest("label")?.textContent).toBe("Clean old files (frees ~100 GiB, keeps 28.0 GiB written in the last 24 h)");
    // The whole target's old files hold the folder's: counted once.
    fireEvent.click(deps);
    await waitFor(() => expect(within(region(container)).getByText(/selected · frees/).textContent).toBe("2 items selected · frees 120 GiB"));
    fireEvent.click(within(region(container)).getByRole("checkbox", { name: `Clean old files in ${target}` }));
    await waitFor(() => expect(within(region(container)).getByText(/selected · frees/).textContent).toBe("1 item selected · frees 100 GiB"));
    fireEvent.click(within(region(container)).getByRole("button", { name: "Clean 1 item" }));
    await waitFor(() => expect(fake.cleaned).toEqual([[`old-files:${target}/debug/deps`]]));
  });

  it("counts old files once with their folder, a folder chosen whole, and one inside", () => {
    const t = "/home/me/app/target";
    const old = (path: string, gib: number) => ({ id: `old-files:${path}`, private: gib * GIB });
    // Old files inside a folder chosen whole, or inside a folder whose old files are chosen.
    expect(freesTogether([{ id: t, private: 128 * GIB }, old(`${t}/debug`, 90)])).toBe(128 * GIB);
    expect(freesTogether([old(t, 120), old(`${t}/debug`, 90)])).toBe(120 * GIB);
    // The old files of the very folder chosen whole.
    expect(freesTogether([{ id: t, private: 128 * GIB }, old(t, 120)])).toBe(128 * GIB);
    // A folder offered whole holds only old files, which the outer's old files count.
    expect(freesTogether([old(t, 120), { path: `${t}/release`, private: 30 * GIB }])).toBe(120 * GIB);
    // Side by side, each counts.
    expect(freesTogether([old(`${t}/debug`, 90), { path: `${t}/release`, private: 30 * GIB }])).toBe(120 * GIB);
  });

  it("drops checked old files once the view no longer offers them", async () => {
    const withOld = { ...hosted, old_files: { private: 120 * GIB, files: 400_000 } };
    const { fake, host, container } = await opened(withOld);
    fireEvent.click(within(region(container)).getByRole("checkbox", { name: `Clean old files in ${target}` }));
    await waitFor(() => expect(within(region(container)).getByText(/selected · frees/)).toBeInTheDocument());
    fake.current = viewOf(scanOf([home], { items: [...items, hosted] }));
    host.send({ type: "changed", files: ["scans/2026-12-23T10-00-00Z.json"] });
    await waitFor(() => expect(within(region(container)).queryByText(/selected · frees/)).toBeNull());
    expect(within(region(container)).queryByRole("checkbox", { name: `Clean old files in ${target}` })).toBeNull();
  });

  it("reads an item's folders once more after a read under way, and shows that newest read", async () => {
    const { fake, host, folders } = await opened();
    const busy = structuredClone(tree);
    busy.tree!.children[1].verdict = { is: "in_use", reasons: ["lldb (process 41) holds deps/libapp.rlib"] };
    // The first read from here answers only once let go, with release still offered; the next at
    // once, with release in use.
    let letGo: () => void = () => undefined;
    const slow = new Promise<void>((resolve) => (letGo = resolve));
    let reads = 0;
    fake.treeRead = () => (++reads === 1 ? slow.then(() => tree) : busy);
    host.send({ type: "changed", files: ["keep.json"] });
    await waitFor(() => expect(reads).toBe(1));
    // Two more notices during it cost one read, which waits for the first to end.
    host.send({ type: "changed", files: ["keep.json"] });
    host.send({ type: "changed", files: ["keep.json"] });
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(reads).toBe(1);
    letGo();
    await waitFor(() => expect(within(folders).queryByRole("checkbox")).toBeNull());
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(reads).toBe(2);
  });

  it("drops a checked folder once its item's folders, read again, no longer offer it", async () => {
    const { fake, host, container, folders } = await opened();
    fireEvent.click(within(folders).getByRole("checkbox", { name: `Select ${target}/release` }));
    await waitFor(() => expect(within(region(container)).getByText(/selected · frees/)).toBeInTheDocument());
    const busy = structuredClone(tree);
    busy.tree!.children[1].verdict = { is: "in_use", reasons: ["lldb (process 41) holds deps/libapp.rlib"] };
    fake.trees[target] = busy;
    host.send({ type: "changed", files: ["keep.json"] });
    await waitFor(() => expect(within(region(container)).queryByText(/selected · frees/)).toBeNull());
    expect(within(folders).queryByRole("checkbox")).toBeNull();
  });
});

describe("the items when there is little to show", () => {
  it("says in a sentence that nothing can be deleted, and how much is in use", async () => {
    const busy = items.filter((one) => one.verdict.is === "in_use" || one.verdict.is === "kept");
    const { container } = renderWithFakeHost({ actions: trubbish(viewOf(scanOf([home], { items: busy }))).actions });
    const list = await within(container).findByRole("region", { name: "Items" });
    expect(within(list).getByRole("status").textContent).toBe("Nothing can be deleted right now. 4.0 GiB is in use or kept; In use or kept says why.");
    // No empty list with a dead checkbox and Clean 0 items; the Show filter stays.
    expect(within(list).queryByRole("checkbox")).toBeNull();
    expect(within(list).getByLabelText("Show")).toBeInTheDocument();
  });

  it("counts in the Show menu only what a running clean hasn't removed", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    fake.cleaning = cleaningOf([cleaningItem("/home/me/repos/app/target", 150 * GIB, { state: "deleted" }), cleaningItem(`docker:volume:${"a".repeat(64)}`, 20 * GIB, { state: "working" })]);
    const { container } = renderWithFakeHost({ actions });
    const list = await within(container).findByRole("region", { name: "Items" });
    await waitFor(() => expect([...(within(list).getByLabelText("Show") as HTMLSelectElement).options][0].text).toBe("Can be deleted · 1"));
  });
});

describe("reading the newest scan", () => {
  it("says why it failed, with Try again, and stops saying it's reading", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    let fails = true;
    const { container } = renderWithFakeHost({
      actions: {
        ...actions,
        view: () => {
          if (fails) throw new CallError("can't read the newest scan", { stage: "run", exit_code: 1, stderr: "can't read the newest scan" });
          return actions.view();
        },
      },
    });
    expect((await within(container).findByRole("alert")).textContent).toContain("can't read the newest scan");
    expect(within(container).queryByText("Reading Trubbish's newest scan…")).toBeNull();
    fails = false;
    fireEvent.click(within(container).getByRole("button", { name: "Try again" }));
    await within(container).findByRole("region", { name: "Items" });
    expect(within(container).queryByRole("alert")).toBeNull();
    expect(fake.views).toBe(1);
  });
});

describe("what Prompting Time holds", () => {
  const DAY = 86_400_000;
  const entry = (held_id: string, path: string, bytes: number, held_at: number): Held => ({ held_id, path, lossy: false, bytes, files: 3, held_at, deletes_at: held_at + 7 * DAY });

  it("says a clean held an item, which frees nothing until Prompting Time deletes it", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    fake.cleaning = cleaningOf([cleaningItem("/data/state/.codex/sessions/2025/01", 6 * GIB, { state: "held", to_hold: true, says: "held as held-1-1" })], {
      finished_at: "2026-12-23T10:05:00Z",
      free_before: 358 * GIB,
      free_after: 358 * GIB,
    });
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByText("Deleted 0 bytes · Held 6.0 GiB, freed only when Prompting Time deletes it after 7 days · Freed 0 bytes");
    expect(container.querySelector(".t-clean-summary")?.textContent).toContain("1 held by Prompting Time");
  });

  it("lists each held entry with when it goes, and Put back sends its held ID", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const at = Date.now() - 1 * DAY - 60_000;
    fake.held = { available: true, entries: [entry("held-1-1", "/data/state/.codex/sessions/2025/01", 6 * GIB, at), entry("held-1-2", "/data/state/.codex/sessions/2025/02", 2 * GIB, at)] };
    const { container } = renderWithFakeHost({ actions, confirmActions: ["put-back"], confirm: () => true });
    const held = await within(container).findByRole("region", { name: "Held" });
    const on = new Date(at + 7 * DAY).toLocaleDateString(undefined, { month: "short", day: "numeric" });
    expect(held.textContent).toContain(`6.0 GiB · 3 files · deletes on ${on} (in 6 days)`);
    expect(within(held).getAllByText(`deletes on ${on} (in 6 days)`)[0]).toHaveAttribute("title", formatLocalTime(at + 7 * DAY));
    fireEvent.click(within(held).getByRole("button", { name: "Put back /data/state/.codex/sessions/2025/01" }));
    await waitFor(() => expect(fake.putBack).toEqual([["held-1-1"]]));
    await waitFor(() => expect(within(held).queryByText("/data/state/.codex/sessions/2025/01")).toBeNull());
    expect(held.textContent).toContain("/data/state/.codex/sessions/2025/02");
  });

  it("says why Put back failed, and a cancelled confirmation leaves it held", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    fake.held = { available: true, entries: [entry("held-1-1", "/data/state/notes", GIB, Date.UTC(2026, 11, 20))] };
    let confirms = false;
    let asked = 0;
    const { container } = renderWithFakeHost({ actions, confirmActions: ["put-back"], confirm: () => (asked++, confirms) });
    const held = await within(container).findByRole("region", { name: "Held" });
    const putBack = within(held).getByRole("button", { name: "Put back /data/state/notes" });
    fireEvent.click(putBack);
    await waitFor(() => expect(asked).toBe(1));
    await waitFor(() => expect(putBack).toBeEnabled());
    expect(fake.putBack).toEqual([]);
    expect(within(held).queryByRole("alert")).toBeNull();

    confirms = true;
    fake.putBackRefuses = "something is at /data/state/notes now, so it stays held";
    fireEvent.click(putBack);
    expect((await within(held).findByRole("alert")).textContent).toContain("something is at /data/state/notes now, so it stays held");
    expect(held.textContent).toContain("/data/state/notes");
  });

  it("shows nothing where Prompting Time holds nothing", async () => {
    const { actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    expect(within(container).queryByRole("region", { name: "Held" })).toBeNull();
  });
});

function cleaningItem(id: string, bytes: number, extra: Partial<CleaningItem> = {}): CleaningItem {
  return { id, name: id, private: bytes, to_trash: false, to_hold: false, state: "waiting", step: null, done: null, total: null, says: null, ...extra };
}

function cleaningOf(items: CleaningItem[], extra: Partial<Cleaning> = {}): Cleaning {
  return { started_at: "2026-12-23T10:00:00Z", finished_at: null, stopping: false, free_before: 358 * GIB, free_after: null, problem: null, items, by_agent: false, ...extra };
}

describe("the disk map", () => {
  /** Each element scrollIntoView was called on, in order. */
  const scrolled: Element[] = [];
  beforeEach(() => {
    scrolled.length = 0;
    Element.prototype.scrollIntoView = function (this: Element) {
      scrolled.push(this);
    };
  });
  const map = async (container: HTMLElement) => within(container).findByRole("group", { name: /^Disk map/ });
  const tile = async (container: HTMLElement, name: string) => within(await map(container)).getByRole("button", { name: new RegExp(`^${name.replace(/[/.]/g, "\\$&")} `) });

  it("colors each item's tile by its verdict, and folders Trubbish doesn't label gray", async () => {
    const { container } = renderWithFakeHost({ actions: trubbish(viewOf(mapped)).actions });
    expect(await tile(container, "app/target")).toHaveAttribute("data-tone", "danger");
    expect(await tile(container, "app/target")).toHaveAccessibleName("app/target 150 GiB · Can be deleted");
    expect(await tile(container, "app-merged")).toHaveAttribute("data-tone", "warning");
    expect(await tile(container, "busy/target")).toHaveAccessibleName("busy/target 2.0 GiB · In use");
    expect(await tile(container, "notes")).toHaveAttribute("data-tone", "neutral");
    expect(within(await map(container)).getByRole("group", { name: ".cache, 20.0 GiB" })).toBeInTheDocument();
    expect(await tile(container, "uv")).toHaveAccessibleName("uv 20.0 GiB · Can be deleted");
    // Library holds nothing Trubbish recognizes, so it is one gray tile.
    expect(await tile(container, "Library")).toHaveAttribute("data-tone", "neutral");
    // The temporary folder and a 2 MiB file are each under 1% of the map and offer nothing.
    expect(await tile(container, "Everything else")).toHaveAccessibleName("Everything else 2.0 GiB");
  });

  it("labels a name that repeats across folders with more of its path", () => {
    const folder = (name: string, children: Node[] = []) => ({ ...home.children[0], name, private: 50 * GIB, blocks: 50 * GIB, children });
    const scan = scanOf([{ ...home, children: [folder("repos", [folder("app", [folder("target")])]), folder("work", [folder("app", [folder("target")])])] }], {
      items: [item("/home/me/repos/app/target", { private: 50 * GIB }), item("/home/me/work/app/target", { private: 50 * GIB })],
    });
    const labels = mapTiles(scan).flatMap((tile) => (tile.children ?? [tile]).map((child) => child.label));
    expect(labels).toEqual(["repos/app/target", "work/app/target"]);
  });

  it("joins an offered folder's small items of a verdict into one labeled tile, and small gray tiles into other", () => {
    const leaf = (name: string, bytes: number) => node(name, bytes, bytes, [], { kind: "folder" });
    const modules = ["a", "b", "c"].map((name) => node(name, 0.4 * GIB, 0.4 * GIB, [leaf("node_modules", 0.4 * GIB)]));
    const scan = scanOf([node("/home/me", 200 * GIB, 200 * GIB, [node("repos", 101.6 * GIB, 101.6 * GIB, [leaf("big", 100 * GIB), ...modules, leaf("x", 0.2 * GIB), leaf("y", 0.2 * GIB)]), leaf("Library", 98.4 * GIB)])], {
      items: [
        ...["a", "b"].map((name) => item(`/home/me/repos/${name}/node_modules`, { kind: "node-modules", private: 0.4 * GIB })),
        item("/home/me/repos/c/node_modules", { private: 0.4 * GIB, verdict: { is: "check_first" } }),
      ],
    });
    const repos = mapTiles(scan).find((tile) => tile.label === "repos")!;
    const tiles = repos.children!.map((tile) => [tile.label, tile.tone ?? "neutral", Math.round((tile.value / GIB) * 10) / 10]);
    // Two small red items join; one small amber one stays alone; a, b, c, x, and y, each under 0.3% and gray, join other.
    expect(tiles).toEqual([
      ["big", "neutral", 100],
      ["2 node_modules", "danger", 0.8],
      ["c/node_modules", "warning", 0.4],
      ["other", "neutral", 0.4],
    ]);
    expect(repos.children!.find((tile) => tile.label === "2 node_modules")?.members).toEqual(["/home/me/repos/a/node_modules", "/home/me/repos/b/node_modules"]);
  });

  it("splits Docker's disk image into its Docker items by verdict and the rest of the image", () => {
    const image = node("data.img.raw", 60 * GIB, 60 * GIB);
    const scan = scanOf([node("/home/me", 100 * GIB, 100 * GIB, [node("Library", 100 * GIB, 100 * GIB, [node("Group Containers", 60 * GIB, 60 * GIB, [node("HQ.dev.orbstack", 60 * GIB, 60 * GIB, [node("data", 60 * GIB, 60 * GIB, [image])])]), node("Caches", 40 * GIB, 40 * GIB, [], { kind: "folder" })])])], {
      items: [
        item("docker:volume:db", { name: "Docker volume db", private: 40 * GIB, verdict: { is: "check_first" } }),
        item("docker:image:sha256:abc", { name: "Docker image app", private: 5 * GIB, verdict: { is: "in_use", reasons: ["a container uses it"] } }),
      ],
    });
    const library = mapTiles(scan).find((tile) => tile.label === "Library")!;
    expect(library.children!.map((tile) => [tile.label, tile.tone ?? "neutral", tile.value / GIB])).toEqual([
      ["Docker volume db", "warning", 40],
      ["Docker image app", "neutral", 5],
      ["rest of OrbStack's disk image", "neutral", 15],
      ["Caches", "neutral", 40],
    ]);
  });

  it("finds the largest of a joined tile's items in the list", async () => {
    const small = (name: string, gib: number) => node(name, gib * GIB, gib * GIB, [node("target", gib * GIB, gib * GIB, [], { kind: "folder" })]);
    const scan = scanOf([node("/home/me", 300 * GIB, 300 * GIB, [node("repos", 300 * GIB, 300 * GIB, [node("big", 297.8 * GIB, 297.8 * GIB, [], { kind: "folder" }), small("a", 1), small("b", 1.2)])])], {
      items: [item("/home/me/repos/b/target", { private: 1.2 * GIB }), item("/home/me/repos/a/target", { private: GIB })],
    });
    const { container } = renderWithFakeHost({ actions: trubbish(viewOf(scan)).actions });
    const joined = await tile(container, "2 target");
    expect(joined).toHaveAttribute("data-tone", "danger");
    fireEvent.mouseOver(joined);
    expect(joined).toHaveAttribute("title", "~/repos/b/target\n~/repos/a/target\nClick to find the largest in the list.");
    fireEvent.click(joined);
    const row = () => container.querySelector('.pt-selectable-row[data-key="/home/me/repos/b/target"]');
    await waitFor(() => expect(row()).toHaveAttribute("aria-current", "true"));
    expect(scrolled).toEqual([row()]);
    expect(await tile(container, "2 target")).toHaveAttribute("aria-current", "true");
  });

  it("scrolls to the row of the tile clicked and marks it, switching to the view that shows it", async () => {
    const { container } = renderWithFakeHost({ actions: trubbish(viewOf(mapped)).actions });
    fireEvent.click(await tile(container, "app/target"));
    const target = () => container.querySelector('.pt-selectable-row[data-key="/home/me/repos/app/target"]');
    await waitFor(() => expect(target()).toHaveAttribute("aria-current", "true"));
    expect(scrolled).toEqual([target()]);
    expect(await tile(container, "app/target")).toHaveAttribute("aria-current", "true");

    fireEvent.click(await tile(container, "app-merged"));
    const merged = () => container.querySelector('.pt-selectable-row[data-key="/home/me/repos/app-merged"]');
    await waitFor(() => expect(merged()).toHaveAttribute("aria-current", "true"));
    expect((within(container).getByLabelText("Show") as HTMLSelectElement).value).toBe("check_first");
    expect(scrolled.at(-1)).toBe(merged());

    fireEvent.click(await tile(container, "busy/target"));
    const busy = () => container.querySelector('.t-busy [data-key="/home/me/repos/busy/target"]');
    await waitFor(() => expect(busy()).toHaveAttribute("aria-current", "true"));
    expect((within(container).getByLabelText("Show") as HTMLSelectElement).value).toBe("in_use");
    expect(scrolled.at(-1)).toBe(busy());
  });

  it("opens the size list to a folder's tile, and Everything else goes nowhere", async () => {
    const { container } = renderWithFakeHost({ actions: trubbish(viewOf(mapped)).actions });
    fireEvent.click(await tile(container, "notes"));
    await waitFor(() => expect(row(container, "notes")).toHaveAttribute("aria-current", "true"));
    expect(scrolled).toEqual([container.querySelector('[data-key="/home/me/repos/notes"]')]);
    fireEvent.click(await tile(container, "Everything else"));
    expect(scrolled).toHaveLength(1);
  });

  it("leaves a checked row checked when a tile switches the view", async () => {
    const { container } = renderWithFakeHost({ actions: trubbish(viewOf(mapped)).actions });
    const items = await within(container).findByRole("region", { name: "Items" });
    fireEvent.click(within(items).getByRole("checkbox", { name: "/home/me/repos/app/target" }));
    fireEvent.click(await tile(container, "app-merged"));
    await waitFor(() => expect(items.querySelector(".pt-selectable-summary")?.textContent).toBe("1 selected · frees 150 GiB · 1 not shown"));
  });
});

describe("what happens while the agent cleans", () => {
  const target = "/home/me/repos/app/target";
  const uv = "/home/me/.cache/uv";
  const today = () => new Date().toISOString();
  const map = (container: HTMLElement) => within(container).getByRole("group", { name: /^Disk map/ });
  const tileNamed = (container: HTMLElement, name: RegExp) => within(map(container)).queryByRole("button", { name });

  it("shows no Now, no done list, and All items and Last 30 days closed while nothing runs", async () => {
    const line = (at: string, free: number) => ({ at, free, used: 926 * GIB - free, can_be_deleted: 0, check_first: 0 });
    const { actions } = trubbish(viewOf(mapped, { history: [line("2026-12-01T06:00:00Z", 300 * GIB), line("2026-12-23T09:56:24Z", 358 * GIB)] }));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("group", { name: /^Disk map/ });
    expect(within(container).queryByRole("region", { name: "Now" })).toBeNull();
    expect(within(container).queryByRole("list", { name: "Done" })).toBeNull();
    const all = within(container).getByText("All items (5)").closest("details")!;
    expect(all).not.toHaveAttribute("open");
    expect(within(container).getByText("Last 30 days").closest("details")).not.toHaveAttribute("open");
    // A tile clicked opens All items to its row.
    Element.prototype.scrollIntoView = () => undefined;
    fireEvent.click(within(map(container)).getByRole("button", { name: /^app\/target / }));
    await waitFor(() => expect(all).toHaveAttribute("open"));
  });

  it("says what it deletes now, ticks off what went, and updates free space and the bar after each item", async () => {
    const { fake, actions } = trubbish(viewOf(mapped));
    fake.cleaning = cleaningOf([cleaningItem(uv, 20 * GIB, { state: "working", done: 5 * GIB, total: 20 * GIB }), cleaningItem(target, 150 * GIB)], { by_agent: true, started_at: today() });
    const { host, container } = renderWithFakeHost({ actions });
    const now = await within(container).findByRole("region", { name: "Now" });
    expect(now.querySelector(".t-now-what")?.textContent).toBe("Nowdeleting ~/.cache/uv · 25%");
    expect(now.textContent).toContain("The agent is cleaning: 0 bytes of 170 GiB · 0 of 2 items");
    const summary = within(container).getByRole("region", { name: "Summary" });
    expect(summary.querySelector(".t-big")?.textContent).toBe("358 GiB free of 926 GiB");
    const bar = within(summary).getByRole("meter", { name: "Disk space used" });
    expect(bar).toHaveAttribute("aria-valuenow", String(568 * GIB));
    expect(summary.textContent).not.toContain("freed today");
    // The uv cache's tile is striped while it goes.
    expect(tileNamed(container, /^uv /)).toHaveAttribute("data-busy");
    expect(tileNamed(container, /^uv /)).toHaveAccessibleName("uv 20.0 GiB · Deleting… 25%, Can be deleted");

    fake.cleaning = cleaningOf([cleaningItem(uv, 20 * GIB, { state: "deleted" }), cleaningItem(target, 150 * GIB, { state: "working" })], { by_agent: true, started_at: today() });
    host.send({ type: "changed", files: ["clean/progress.json"] });
    await waitFor(() => expect(now.querySelector(".t-now-what")?.textContent).toBe("Nowdeleting ~/repos/app/target"));
    expect(now.textContent).toContain("The agent is cleaning: 20.0 GiB of 170 GiB · 1 of 2 items");
    const done = within(now).getByRole("list", { name: "Done" });
    expect(within(done).getAllByRole("listitem").map((line) => line.textContent)).toEqual(["✓ ~/.cache/uv 20.0 GiB"]);
    expect(summary.querySelector(".t-big")?.textContent).toBe("378 GiB free of 926 GiB");
    expect(bar).toHaveAttribute("aria-valuenow", String(548 * GIB));
    expect(summary.querySelector(".t-freed")?.textContent).toBe("▲ 20.0 GiB freed today");
  });

  it("shows a removed item's tile as freed for a moment, then lays the map out without it", async () => {
    const { fake, actions } = trubbish(viewOf(mapped));
    fake.cleaning = cleaningOf([cleaningItem(uv, 20 * GIB, { state: "working" }), cleaningItem(target, 150 * GIB)], { by_agent: true });
    const { host, container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Now" });
    expect(tileNamed(container, /^uv /)).toHaveAttribute("data-busy");
    expect(within(map(container)).getByRole("group", { name: ".cache, 20.0 GiB" })).toBeInTheDocument();

    fake.cleaning = cleaningOf([cleaningItem(uv, 20 * GIB, { state: "deleted" }), cleaningItem(target, 150 * GIB, { state: "working" })], { by_agent: true });
    host.send({ type: "changed", files: ["clean/progress.json"] });
    await waitFor(() => expect(tileNamed(container, /^uv /)).toHaveAttribute("data-tone", "success"));
    expect(tileNamed(container, /^uv /)).toHaveAccessibleName("uv 20.0 GiB · freed 20.0 GiB");
    expect(tileNamed(container, /^uv /)).not.toHaveAttribute("data-busy");
    expect(tileNamed(container, /^app\/target /)).toHaveAttribute("data-busy");
    // Then it leaves, and its folder with it, the rest of the map laid out again.
    await waitFor(() => expect(tileNamed(container, /^uv /)).toBeNull(), { timeout: FREED_MS + 2000 });
    expect(within(map(container)).queryByRole("group", { name: /^\.cache/ })).toBeNull();
    expect(tileNamed(container, /^app\/target /)).toBeInTheDocument();
  });

  it("reads a running clean's progress about once a second, without a change notice", async () => {
    const { fake, actions } = trubbish(viewOf(mapped));
    fake.cleaning = cleaningOf([cleaningItem(uv, 20 * GIB, { state: "working" }), cleaningItem(target, 150 * GIB)], { by_agent: true });
    const { container } = renderWithFakeHost({ actions });
    const now = await within(container).findByRole("region", { name: "Now" });
    fake.cleaning = cleaningOf([cleaningItem(uv, 20 * GIB, { state: "deleted" }), cleaningItem(target, 150 * GIB, { state: "working" })], { by_agent: true });
    await waitFor(() => expect(now.querySelector(".t-now-what")?.textContent).toBe("Nowdeleting ~/repos/app/target"), { timeout: CLEANING_POLL_MS + 1000 });
  });

  it("with less motion asked for, drops a removed item's tile at once", async () => {
    vi.stubGlobal("matchMedia", (query: string) => ({ matches: query === "(prefers-reduced-motion: reduce)", media: query, addEventListener() {}, removeEventListener() {} }));
    const { fake, actions } = trubbish(viewOf(mapped));
    fake.cleaning = cleaningOf([cleaningItem(uv, 20 * GIB, { state: "working" }), cleaningItem(target, 150 * GIB)]);
    const { host, container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Now" });
    fake.cleaning = cleaningOf([cleaningItem(uv, 20 * GIB, { state: "deleted" }), cleaningItem(target, 150 * GIB, { state: "working" })]);
    host.send({ type: "changed", files: ["clean/progress.json"] });
    await waitFor(() => expect(tileNamed(container, /^app\/target /)).toHaveAttribute("data-busy"));
    expect(tileNamed(container, /^uv /)).toBeNull();
    expect(container.querySelector('[data-tone="success"]')).toBeNull();
    // And the map's and the bar's own motion stops.
    const reduced = /@media \(prefers-reduced-motion: reduce\) \{[\s\S]*?\n\}/.exec(appCss)?.[0] ?? "";
    expect(reduced).toMatch(/\.t-map \.dt-tile \{\s*transition: none;/);
    expect(reduced).toMatch(/\.t-map \.dt-tile\[data-tone="success"\] \{\s*animation: none;/);
    expect(reduced).toMatch(/\.t-bar-used \{\s*transition: none;/);
    vi.unstubAllGlobals();
  });

  it("draws at most the largest 30 tiles, the rest in Everything else", () => {
    const folders = Array.from({ length: 40 }, (_, at) => node(`f${at}`, (at + 1) * GIB, (at + 1) * GIB, [], { kind: "folder" }));
    const scan = scanOf([node("/home/me", 820 * GIB, 820 * GIB, folders)]);
    const tiles = largest(mapTiles(scan));
    expect(tiles).toHaveLength(MAX_TILES + 1);
    expect(tiles.at(-1)).toMatchObject({ label: "Everything else", value: 55 * GIB });
    expect(tiles.reduce((sum, tile) => sum + tile.value, 0)).toBe(820 * GIB);
  });
});

describe("the chat", () => {
  const target = "/home/me/repos/app/target";
  const merged = "/home/me/repos/app-merged";
  /** The chat's context as eevee-chat says it, with its last turn's tokens and the chat's total
   * (Ditto's ContextTokens). */
  const CONTEXT: ContextTokens = {
    used: 312_000,
    window: 1_000_000,
    compacts_at: 500_000,
    last_turn: { input: 18_000, cache_read: 290_000, cache_write: 4_000, output: 2_000 },
    turns_total: { input: 40_000, cache_read: 900_000, cache_write: 12_000, output: 9_000 },
  };
  /** A chat whose agent proposed `ids` for cleaning. */
  const proposing = (ids: string[]): ChatResponse => ({
    format: 1,
    chat_id: "0123456789abcdef0123456789abcdef",
    ai: "devin",
    model: "claude-opus-5-5-medium",
    effort: null,
    context_budget: null,
    next: { ai: "devin", model: "claude-opus-5-5-medium" },
    level: "auto",
    chat: {
      format: 1,
      id: "0123456789abcdef0123456789abcdef",
      status: "idle",
      items: [
        { kind: "user", id: "u1", text: "I need 100 GiB", at: 1 },
        { kind: "proposal", id: "p1", title: "Free 153 GiB", body: "Build output nothing uses, and a merged worktree.", target: `select:${JSON.stringify(ids)}` },
      ],
      queue: [],
      queue_held: false,
      context: CONTEXT,
      first_seq: 0,
      has_older: false,
      has_newer: false,
      total: 2,
    },
  });
  const region = (container: HTMLElement) => within(container).getByRole("region", { name: "Items" });
  const selection = (container: HTMLElement) => region(container).querySelector(".pt-selectable-summary")?.textContent;

  it("sends a message to the chat", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    const composer = container.querySelector(".t-chat textarea") as HTMLTextAreaElement;
    fireEvent.input(composer, { target: { value: "I need 100 GiB" } });
    const send = container.querySelector(".t-chat button[type=submit]") as HTMLButtonElement;
    await waitFor(() => expect(send).not.toBeDisabled());
    fireEvent.click(send);
    // The first chat runs what a new chat starts with.
    await waitFor(() => expect(fake.sent).toEqual([["--new", "--ai=devin", "--model=claude-opus-5-5-medium-fast", "I need 100 GiB"]]));
  });

  it("a message that doesn't send stays in the composer, with why", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    fake.chat = proposing([]);
    fake.sendRefuses = "Trubbish can't save the message";
    const { container } = renderWithFakeHost({ actions });
    const card = await within(container).findByRole("region", { name: "Free 153 GiB" });
    // The proposal's title sits under the chat's h2 "Ask Trubbish".
    expect(within(card).getByRole("heading", { level: 3, name: "Free 153 GiB" })).toBeInTheDocument();
    // At the card's text size, not a browser h3's 1.17em, larger than the h2 above it.
    expect(/\.t-proposal h3 \{[^}]*font-size: inherit;/.test(appCss)).toBe(true);
    const composer = container.querySelector(".t-chat textarea") as HTMLTextAreaElement;
    fireEvent.input(composer, { target: { value: "What can go?" } });
    const send = container.querySelector(".t-chat button[type=submit]") as HTMLButtonElement;
    await waitFor(() => expect(send).not.toBeDisabled());
    fireEvent.click(send);
    await waitFor(() => expect(fake.sent).toEqual([["--item", "0123456789abcdef0123456789abcdef", "What can go?"]]));
    await within(container).findByText(/can't save the message/);
    await waitFor(() => expect(composer.value).toBe("What can go?"));
  });

  it("the picker by Send chooses the model, refreshes a stale list once, and another AI starts a new chat", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    fake.chat = proposing([]);
    const { container } = renderWithFakeHost({ actions });
    const chat = container.querySelector(".t-chat") as HTMLElement;
    const picker = await within(chat).findByRole("button", { name: /^Agent: / });
    // It sits in the composer's row, by Send, not in the header.
    expect(picker.closest(".sc-composer")).not.toBeNull();
    expect(within(chat).queryByRole("group", { name: "Agent" })).toBeNull();
    // The list came back stale, so it is read again from the CLI, once.
    await waitFor(() => expect(fake.listed).toEqual([["devin"], ["--refresh", "devin"]]));
    await waitFor(() => expect(picker).toHaveAccessibleName("Agent: Claude Opus 5.5 Medium"));
    fireEvent.click(picker);
    const menu = await within(document.body).findByRole("menu");
    const group = (name: string) => within(within(menu).getByRole("group", { name: new RegExp(`^${name}`) }));
    expect(group("Effort").getAllByRole("menuitemradio").map((item) => item.textContent)).toEqual(["Medium"]);
    // Fast picks the chat's fast variant, from the chat's next message.
    fireEvent.click(within(menu).getByRole("menuitemcheckbox", { name: "Fast" }));
    const id = "0123456789abcdef0123456789abcdef";
    await waitFor(() => expect(fake.chosen).toEqual([["--item", id, JSON.stringify({ ai: "devin", model: "claude-opus-5-5-medium-fast" })]]));
    // The size the agent compacts at is the context ring's, not the picker's.
    expect(within(menu).queryByRole("group", { name: /^Compacts at/ })).toBeNull();
    // Refresh asks the CLI again.
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Refresh models" }));
    await waitFor(() => expect(fake.listed).toHaveLength(3));
    expect(fake.listed[2]).toEqual(["--refresh", "devin"]);

    // Another AI is what a new chat starts with, and the panel empties for it.
    fake.chat = { ...fake.chat, next: { ai: "claude" } };
    fireEvent.click(group("AI").getByRole("menuitemradio", { name: "Claude Code" }));
    await waitFor(() => expect(fake.chosen[1]).toEqual([JSON.stringify({ ai: "claude" })]));
    await waitFor(() => expect(within(container).queryByRole("region", { name: "Free 153 GiB" })).toBeNull());
    await waitFor(() => expect(picker).toHaveAccessibleName(/^Agent: /));
    const composer = container.querySelector(".t-chat textarea") as HTMLTextAreaElement;
    fireEvent.input(composer, { target: { value: "Hello" } });
    const send = container.querySelector(".t-chat button[type=submit]") as HTMLButtonElement;
    await waitFor(() => expect(send).not.toBeDisabled());
    fireEvent.click(send);
    await waitFor(() => expect(fake.sent).toEqual([["--new", "--ai=claude", "Hello"]]));
  });

  it("the header's history lists past chats, searches and loads more through chat-list, and opens one", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const current = proposing([]);
    const older = "fedcba9876543210fedcba9876543210";
    fake.chat = current;
    fake.chats = [
      { id: current.chat_id!, title: "I need 100 GiB", started_at: 1, last_at: Date.now() - 60_000, ai: "devin", model: "claude-opus-5-5-medium", status: "idle", messages: 1 },
      { id: older, title: "What's using memory?", started_at: 1, last_at: Date.now() - 86_400_000, ai: "claude", model: null, status: "idle", messages: 2 },
    ];
    fake.opens[older] = { ...current, chat_id: older, ai: "claude", model: null, context_budget: null, chat: { ...current.chat!, id: older, items: [{ kind: "user", id: "u9", text: "Which app uses the most memory?", at: 1 }], context: null } };
    const { container } = renderWithFakeHost({ actions });
    const chat = container.querySelector(".t-chat") as HTMLElement;
    await within(chat).findByRole("region", { name: "Free 153 GiB" });
    // The title, the history, and New chat share the header.
    const heading = within(chat).getByRole("heading", { name: "Ask Trubbish" });
    const header = heading.parentElement as HTMLElement;
    expect(within(header).getByRole("button", { name: "Chat history" })).toBeInTheDocument();
    expect(within(header).getByRole("button", { name: "New chat" })).toBeInTheDocument();
    await waitFor(() => expect(fake.chatLists[0]).toEqual([]));

    fireEvent.click(within(header).getByRole("button", { name: "Chat history" }));
    const history = await within(document.body).findByRole("dialog", { name: "Chat history" });
    await waitFor(() => expect(within(history).getAllByRole("option").map((option) => option.querySelector(".sc-history-name")?.textContent)).toEqual(["I need 100 GiB"]));
    // Load more reads the page after the cursor.
    fireEvent.click(within(history).getByRole("button", { name: "Load more" }));
    await waitFor(() => expect(fake.chatLists.at(-1)).toEqual(["--before", "c1"]));
    await waitFor(() => expect(within(history).getAllByRole("option")).toHaveLength(2));
    // A search asks chat-list for the chats whose title holds it.
    fireEvent.input(within(history).getByRole("combobox", { name: "Search chats" }), { target: { value: "memory" } });
    await waitFor(() => expect(fake.chatLists.at(-1)).toEqual(["--query", "memory"]));
    await waitFor(() => expect(within(history).getAllByRole("option").map((option) => option.querySelector(".sc-history-name")?.textContent)).toEqual(["What's using memory?"]));
    // Opening one shows it, and the next message goes to it.
    fireEvent.click(within(history).getByRole("option"));
    await waitFor(() => expect(fake.opened).toEqual([[older]]));
    await within(chat).findByText("Which app uses the most memory?");
    expect(within(chat).queryByRole("region", { name: "Free 153 GiB" })).toBeNull();
    const composer = chat.querySelector("textarea") as HTMLTextAreaElement;
    fireEvent.input(composer, { target: { value: "And now?" } });
    const send = chat.querySelector("button[type=submit]") as HTMLButtonElement;
    await waitFor(() => expect(send).not.toBeDisabled());
    fireEvent.click(send);
    await waitFor(() => expect(fake.sent).toEqual([["--item", older, "And now?"]]));
  });

  it("the composer's chip is a menu of how the agent runs: Ask at once, Auto through Prompting Time's confirmation", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    fake.chat = proposing([]);
    const { container } = renderWithFakeHost({ actions });
    const chat = container.querySelector(".t-chat") as HTMLElement;
    const chip = await within(chat).findByRole("button", { name: "Permissions: Auto" });
    expect(chip.closest(".sc-composer")).not.toBeNull();
    const pick = async (name: string) => {
      fireEvent.click(within(chat).getByRole("button", { name: /^Permissions: / }));
      const menu = await within(document.body).findByRole("menu");
      return within(menu).getByRole("menuitemradio", { name: new RegExp(`^${name}`) });
    };
    // Each level says what it lets the agent do, the one in effect checked.
    const auto = await pick("Auto");
    expect(auto).toHaveAttribute("aria-checked", "true");
    expect(auto).toHaveTextContent("deletes only through Trubbish's clean, after a fresh check");
    // The level in effect again changes nothing.
    fireEvent.click(auto);
    fireEvent.click(await pick("Ask"));
    await waitFor(() => expect(fake.saved).toEqual([[JSON.stringify({ chat_level: "ask" })]]));
    expect(fake.levels).toEqual([]);
    await within(chat).findByRole("button", { name: "Permissions: Ask" });
    const ask = await pick("Ask");
    expect(ask).toHaveAttribute("aria-checked", "true");
    expect(ask).toHaveTextContent("Asks before anything but reads");
    fireEvent.click(ask);
    // Auto goes through chat-level, a confirmed action.
    fireEvent.click(await pick("Auto"));
    await waitFor(() => expect(fake.levels).toEqual([["auto"]]));
    await within(chat).findByRole("button", { name: "Permissions: Auto" });
    expect(fake.saved).toHaveLength(1);
  });

  it("the context ring says how full the agent's context is and its popover chooses the size it compacts at", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    fake.chat = proposing([]);
    const { container } = renderWithFakeHost({ actions });
    const chat = container.querySelector(".t-chat") as HTMLElement;
    const ring = await within(chat).findByRole("button", { name: "Context: 312k of 500k tokens before it compacts" });
    expect(ring.closest(".sc-composer")).not.toBeNull();
    fireEvent.click(ring);
    const popover = await within(chat).findByRole("dialog", { name: "Context" });
    expect(popover).toHaveTextContent("Last turn: 290k read from cache · 18k new · 4k written to cache · 2k output");
    expect(popover).toHaveTextContent("This chat: 900k read from cache");
    // Devin's sizes, Default first and checked; one is the chat's from its next message.
    const sizes = within(within(popover).getByRole("group", { name: "Compacts at" }));
    expect(sizes.getAllByRole("radio").map((radio) => radio.parentElement?.textContent)).toEqual(["Default", "200k", "300k", "500k", "750k", "1M"]);
    expect(sizes.getByRole("radio", { name: "Default" })).toBeChecked();
    const id = "0123456789abcdef0123456789abcdef";
    // The chat that chat-choose prints compacts at 1M.
    fake.chat = { ...fake.chat, context_budget: 1_000_000 };
    fireEvent.click(sizes.getByRole("radio", { name: "1M" }));
    await waitFor(() => expect(fake.chosen).toEqual([["--item", id, JSON.stringify({ ai: "devin", model: "claude-opus-5-5-medium", context_budget: 1_000_000 })]]));
    await waitFor(() => expect(sizes.getByRole("radio", { name: "1M" })).toBeChecked());
    // Default takes the budget off.
    fireEvent.click(sizes.getByRole("radio", { name: "Default" }));
    await waitFor(() => expect(fake.chosen[1]).toEqual(["--item", id, JSON.stringify({ ai: "devin", model: "claude-opus-5-5-medium" })]));
  });

  it("opens the chat, the main view, at 60% of the page, leaving the page beside it at least 360 pixels", async () => {
    localStorage.setItem("trubbish.chat.width", "384");
    const { actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    const border = await within(container).findByRole("separator", { name: "Resize the chat" });
    // The narrow width an older page kept doesn't stick.
    expect(border).toHaveAttribute("aria-valuenow", String(chatWidth(window.innerWidth)));
    expect(chatWidth(1440)).toBe(864);
    expect(chatWidth(1020)).toBe(612);
    expect(chatWidth(700)).toBe(360);
  });

  it("the chat sits in a pane whose border Matt drags, its width kept for the next visit", async () => {
    localStorage.setItem("trubbish.chat.width.v2", "500");
    const { actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    const border = await within(container).findByRole("separator", { name: "Resize the chat" });
    expect(border).toHaveAttribute("aria-valuenow", "500");
    expect(container.querySelector(".sc-split-pane .t-chat")).not.toBeNull();
    expect(container.querySelector(".sc-split-main .t-page")).not.toBeNull();
    fireEvent.keyDown(border, { key: "ArrowLeft" });
    expect(localStorage.getItem("trubbish.chat.width.v2")).toBe("516");
  });

  it("draws the agent's words and a proposal's body as Markdown, keeping line breaks", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const chat = proposing([target]);
    chat.chat!.items = [
      { kind: "assistant", id: "a1", text: "**150 GiB** in `target`\nand more", streaming: false },
      { kind: "proposal", id: "p1", title: "Free 150 GiB", body: "Why:\n- Rust build output\n- nothing uses it\n\nSee <b>this</b>", target: `select:${JSON.stringify([target])}` },
    ];
    fake.chat = chat;
    const { container } = renderWithFakeHost({ actions });
    const card = await within(container).findByRole("region", { name: "Free 150 GiB" });
    const said = container.querySelector(".t-chat .sc-message .pt-markdown") as HTMLElement;
    expect(said.querySelector("strong")?.textContent).toBe("150 GiB");
    expect(said.querySelector("code")?.textContent).toBe("target");
    expect(said.querySelector("br")).not.toBeNull();
    expect([...card.querySelectorAll(".pt-markdown li")].map((li) => li.textContent)).toEqual(["Rust build output", "nothing uses it"]);
    // HTML in the agent's words is never markup.
    expect(card.querySelector("b")).toBeNull();
    expect(card.textContent).toContain("See");
  });

  it("Add to selection checks the proposed rows, highlights them, shows a view that has them all, and scrolls to them", async () => {
    const scrolled: Element[] = [];
    Element.prototype.scrollIntoView = function (this: Element) {
      scrolled.push(this);
    };
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    fake.chat = proposing([target, merged, "/home/me/gone"]);
    const { container } = renderWithFakeHost({ actions });
    const card = await within(container).findByRole("region", { name: "Free 153 GiB" });
    // Each item on its line, from ~, with its size.
    const named = [...card.querySelectorAll(".t-proposal-items li")].map((li) => [li.querySelector("code")?.textContent, li.querySelector("span")?.textContent]);
    expect(named).toEqual([
      ["~/repos/app/target", "150 GiB"],
      ["~/repos/app-merged", "3.0 GiB"],
    ]);
    expect(card.textContent).toContain("1 not offered by the newest scan");
    expect(selection(container)).toBe("0 selected");
    fireEvent.click(within(card).getByRole("button", { name: "Add to selection" }));
    // One is Can be deleted and one Check first, so the list shows Unused, which has both.
    await waitFor(() => expect(selection(container)).toBe("2 selected · frees 153 GiB"));
    expect((within(region(container)).getByLabelText("Show") as HTMLSelectElement).value).toBe("unused");
    expect(within(region(container)).getByRole("checkbox", { name: target })).toBeChecked();
    expect(within(region(container)).getByRole("checkbox", { name: merged })).toBeChecked();
    expect(within(region(container)).getByRole("checkbox", { name: "Docker volume aaaa" })).not.toBeChecked();
    expect(region(container).querySelectorAll(".t-item[data-suggested]")).toHaveLength(2);
    // The list scrolls to the first row checked, the largest.
    expect(scrolled).toEqual([region(container).querySelector(`.pt-selectable-row[data-key="${target}"]`)]);
    expect(card.textContent).toContain("Checked 2 items in the list");
  });

  it("Add to selection shows Disk, where the rows it checked are, from the Ask tab of a narrow pane or from Memory", async () => {
    const scrolled: Element[] = [];
    Element.prototype.scrollIntoView = function (this: Element) {
      scrolled.push(this);
    };
    Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get: () => 420 });
    try {
      localStorage.setItem("trubbish.tab", "memory");
      const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
      fake.chat = proposing([target]);
      const { container } = renderWithFakeHost({ actions: { ...actions, memory: () => ({ format: 1, pressure: "normal", groups: [], history: [] }) } });
      fireEvent.click(await within(container).findByRole("tab", { name: "Ask" }));
      const card = await within(container).findByRole("region", { name: "Free 153 GiB" });
      fireEvent.click(within(card).getByRole("button", { name: "Add to selection" }));
      await waitFor(() => expect(within(container).getByRole("tab", { name: "Disk" })).toHaveAttribute("aria-selected", "true"));
      expect(within(region(container)).getByRole("checkbox", { name: target })).toBeChecked();
      expect(scrolled).toEqual([region(container).querySelector(`.pt-selectable-row[data-key="${target}"]`)]);
    } finally {
      delete (HTMLElement.prototype as { clientWidth?: number }).clientWidth;
    }
  });

  it("Clean these asks Prompting Time to confirm cleaning exactly the card's items the newest scan offers", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    fake.chat = proposing([target, merged, "/home/me/gone"]);
    const { container } = renderWithFakeHost({ actions });
    const card = await within(container).findByRole("region", { name: "Free 153 GiB" });
    fireEvent.click(within(card).getByRole("button", { name: "Clean these" }));
    await waitFor(() => expect(fake.cleaned).toEqual([[target, merged]]));
    // Nothing was checked in the list: the card cleans its own items.
    expect(selection(container)).toBe("0 selected");
  });

  it("an empty chat starts the cleanup with one button, or a suggested question", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    const chat = container.querySelector(".t-chat") as HTMLElement;
    const start = await within(chat).findByRole("button", { name: "Clean up with the agent" });
    expect(chat.textContent).toContain("Nothing goes until you say so.");
    fireEvent.click(start);
    await waitFor(() => expect(fake.sent).toEqual([["--new", "--ai=devin", "--model=claude-opus-5-5-medium-fast", STARTER]]));
    fireEvent.click(within(chat).getByRole("button", { name: "Free 100 GiB" }));
    await waitFor(() => expect(fake.sent).toHaveLength(2));
    expect(fake.sent[1].at(-1)).toBe("Free 100 GiB");
    expect(within(chat).getByRole("button", { name: "What can I delete?" })).toBeEnabled();
  });

  it("the card for the group that needs Matt's decision cleans the whole group in one confirmation, the items it doesn't name too", async () => {
    const worktrees = ["/home/me/repos/a", "/home/me/repos/b", "/home/me/repos/c", "/home/me/repos/d"].map((id, n) =>
      item(id, { kind: "git-worktree", label: "Git worktree", private: (n + 1) * GIB, temporary: false, verdict: { is: "check_first" } }),
    );
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items: [...items, ...worktrees] })));
    const group = [merged, ...worktrees.map((worktree) => worktree.id)];
    fake.chat = proposing(group);
    const { container } = renderWithFakeHost({ actions });
    const card = await within(container).findByRole("region", { name: "Free 153 GiB" });
    // Three named, the rest as a count.
    expect(card.querySelectorAll(".t-proposal-items li")).toHaveLength(3);
    expect(card.textContent).toContain("and 2 more");
    fireEvent.click(within(card).getByRole("button", { name: "Clean these" }));
    await waitFor(() => expect(fake.cleaned).toEqual([group]));
  });

  it("a clean the agent ran says so", async () => {
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items })));
    fake.cleaning = cleaningOf([cleaningItem(target, 150 * GIB, { state: "deleted" }), cleaningItem(merged, 3 * GIB, { state: "skipped", says: "it is Check first" })], { by_agent: true, finished_at: "2026-12-23T10:01:00Z" });
    const { container } = renderWithFakeHost({ actions });
    await waitFor(() => expect(container.querySelector(".t-cleaning")?.textContent).toContain("Cleaned by the agent"));
  });

  it("the agent's filter_view switches the list once, not a view from before the page opened", async () => {
    const before = { view: "in_use" as const, at: "2026-12-23T09:00:00Z" };
    const { fake, actions } = trubbish(viewOf(scanOf([home], { items }), { agent_view: before }));
    const { host, container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Items" });
    const shown = () => (within(region(container)).getByLabelText("Show") as HTMLSelectElement).value;
    expect(shown()).toBe("can_be_deleted");
    fake.current = viewOf(scanOf([home], { items }), { agent_view: { view: "check_first", at: "2026-12-23T10:00:00Z" } });
    host.send({ type: "changed", files: ["agent-view.json"] });
    await waitFor(() => expect(shown()).toBe("check_first"));
    // Matt switches back; the same agent view doesn't switch it again.
    fireEvent.change(within(region(container)).getByLabelText("Show"), { target: { value: "temporary" } });
    host.send({ type: "changed", files: ["scans/x.json"] });
    await waitFor(() => expect(fake.views).toBeGreaterThan(2));
    expect(shown()).toBe("temporary");
  });
});

describe("in a narrow pane", () => {
  /** Lays every element out `width` pixels wide, as Ditto's SplitPane and the page measure. */
  const wide = (width: number) => Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get: () => width });
  afterEach(() => {
    delete (HTMLElement.prototype as { clientWidth?: number }).clientWidth;
  });
  const tabNames = (container: HTMLElement) => within(within(container).getByRole("tablist", { name: "What Trubbish shows" })).getAllByRole("tab").map((tab) => tab.textContent);
  const rule = (selector: string) => {
    const css = appCss.replace(/\/\*[\s\S]*?\*\//g, "");
    const at = css.indexOf(`${selector} {`);
    return at < 0 ? "" : css.slice(at, css.indexOf("}", at));
  };

  it("in a narrow pane, puts memory's dot on Memory, not on Ask, which comes last there", async () => {
    wide(420);
    const { actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions: { ...actions, memory: () => ({ format: 1, pressure: "critical", groups: [], history: [] }) } });
    await within(container).findByRole("button", { name: "Scan now" });
    await waitFor(() => expect(tabNames(container)).toEqual(["Disk", "Memory", "Ask"]));
    await waitFor(() => expect(container.querySelector(".t-tabs-warn")).not.toBeNull());
    // The rule that draws the dot, without its ::after, picks the tab it draws on.
    const selector = /([^{}]*?)::after \{[^}]*content: "" \/ ", memory pressure high";/.exec(appCss)![1].trim();
    expect([...container.querySelectorAll(selector)].map((tab) => tab.textContent)).toEqual(["Memory"]);
  });

  it("gives the chat a tab of its own beside Disk and Memory, rather than stacking it under the whole page", async () => {
    wide(420);
    const { actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("button", { name: "Scan now" });
    await waitFor(() => expect(tabNames(container)).toEqual(["Disk", "Memory", "Ask"]));
    // Ditto's SplitPane folds into tabs, with Trubbish's own over it rather than Ditto's.
    const layout = container.querySelector(".t-layout") as HTMLElement;
    expect(layout).toHaveAttribute("data-narrow", "tabs");
    expect(within(layout).queryByRole("tablist")).toBeNull();
    const chat = container.querySelector(".t-chat") as HTMLElement;
    // On Disk, the chat isn't drawn under the page; it stays in the document, so its draft lasts.
    expect(chat.closest(".sc-split-pane")).toHaveAttribute("hidden");
    expect(within(container).getAllByRole("heading", { level: 1 })).toHaveLength(1);
    fireEvent.click(within(container).getByRole("tab", { name: "Ask" }));
    await waitFor(() => expect(within(container).getByRole("tab", { name: "Ask" })).toHaveAttribute("aria-selected", "true"));
    expect(chat.closest(".sc-split-pane")).not.toHaveAttribute("hidden");
    expect(within(container).queryByRole("button", { name: "Scan now" })).toBeNull();
    expect(container.querySelector(".t-chat")).toBe(chat);
    // The page's h1 is hidden with the page, so Ask has one of its own, for a screen reader.
    const heading = within(container).getByRole("heading", { level: 1, name: "Trubbish" });
    expect(heading).toHaveClass("t-visually-hidden");
    // The main landmark holds the tabs and the chat, a region in it rather than a complementary one.
    expect(within(container).getByRole("main")).toContainElement(chat);
    expect(within(container).getByRole("region", { name: "Ask Trubbish" })).toBe(chat);
    // The tabs, then the chat filling the rest of the pane.
    expect(rule(".t-narrow[data-asking] > .t-tabs")).toMatch(/block-size:\s*100%/);
    expect(rule(".t-narrow[data-asking] .t-layout")).toMatch(/grid-template-rows:\s*minmax\(0, 1fr\)/);
    fireEvent.click(within(container).getByRole("tab", { name: "Disk" }));
    await within(container).findByRole("button", { name: "Scan now" });
    expect(chat.closest(".sc-split-pane")).toHaveAttribute("hidden");
    expect(container.querySelector(".t-chat")).toBe(chat);
    expect(within(container).getAllByRole("heading", { level: 1 })).toHaveLength(1);
  });

  it("keeps the focus in the chat when the pane crosses 640 px, opening Ask as it narrows", async () => {
    // A ResizeObserver this test fires, as a real one does when Prompting Time's pane resizes.
    const observers: (() => void)[] = [];
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(callback: ResizeObserverCallback) {
          observers.push(() => callback([], this as unknown as ResizeObserver));
        }
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    );
    const resize = (width: number) => (wide(width), observers.forEach((fire) => fire()));
    try {
      wide(1280);
      const { actions } = trubbish(viewOf(scanOf([home], { items })));
      const { container } = renderWithFakeHost({ actions });
      await within(container).findByRole("button", { name: "Scan now" });
      const draft = container.querySelector(".t-chat textarea") as HTMLTextAreaElement;
      draft.focus();
      expect(document.activeElement).toBe(draft);
      resize(420);
      await waitFor(() => expect(within(container).getByRole("tab", { name: "Ask" })).toHaveAttribute("aria-selected", "true"));
      await waitFor(() => expect(document.activeElement).toBe(draft));
      expect(draft.closest(".sc-split-pane")).not.toHaveAttribute("hidden");
      resize(1280);
      await waitFor(() => expect(tabNames(container)).toEqual(["Disk", "Memory"]));
      await waitFor(() => expect(document.activeElement).toBe(draft));
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("keeps the chat beside the page, with no Ask tab, once the pane is wide enough for both", async () => {
    wide(1280);
    const { actions } = trubbish(viewOf(scanOf([home], { items })));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("button", { name: "Scan now" });
    expect(tabNames(container)).toEqual(["Disk", "Memory"]);
    expect(container.querySelector(".t-layout")).not.toHaveAttribute("data-narrow");
    expect(container.querySelector(".sc-split-pane .t-chat")).not.toBeNull();
    // Beside the page, the chat is the page's complementary landmark, outside its main one.
    expect(within(container).getByRole("complementary", { name: "Ask Trubbish" })).toBe(container.querySelector(".t-chat"));
    expect(within(container).getByRole("main")).not.toContainElement(container.querySelector(".t-chat") as HTMLElement);
  });
});
