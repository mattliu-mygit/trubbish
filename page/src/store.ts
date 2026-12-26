import { createMemo, createSignal, createStore, flush, reconcile, snapshot } from "solid-js";
import { CallError, connectHost, createReader, type HostLink } from "solid-ditto/plugin-page";
import type { AgentChoice, AgentChoices, Ai, ChatList, ChatReply } from "solid-ditto/chat";
import type { ChatResponse, CleanProgressResponse, Cleaning, HeldResponse, Item, ItemTreeResponse, ItemView, ScanProgress, ScanProgressResponse, TreeNode, ViewResponse } from "./api.gen";
import { offered, VIEWS } from "./Items";
import type { MemoryGroup, MemoryResponse, MemoryStopping } from "./memoryTypes";
import { offeredNodes, oldFilesNodes } from "./ItemTree";

/** The views of the items, filters over one list (Items.tsx). */
export type View = ItemView;

/** How long rows Add to selection checked stay highlighted. */
export const HIGHLIGHT_MS = 4000;

/** How long an item a clean just removed stays on the disk map, saying what it freed, before the
 * map lays out without it. */
export const FREED_MS = 1600;

/** How often the page reads a running clean's progress again, in milliseconds. */
export const CLEANING_POLL_MS = 1000;

/** How often the page reads memory again while the page shows, in milliseconds. */
export const MEMORY_POLL_MS = 10_000;

/** How often the page reads memory again while a stop runs, in milliseconds. */
export const MEMORY_STOPPING_POLL_MS = 1000;

/** The left column's tabs. */
export type Tab = "disk" | "memory";

/** What All groups is sorted by: memory held, or CPU used now. */
export type MemorySort = "memory" | "cpu";

/** What a new chat runs before Trubbish says what the next one starts with. */
export const FIRST_CHOICE: AgentChoice = { ai: "devin" };

/** Where the page keeps the tab Matt chose last, for the next visit. */
export const TAB_KEY = "trubbish.tab";

/** The tab Matt chose last; Disk at first, and where storage throws, as in Prompting Time's
 * sandboxed frame, the choice lasts while the page is open. */
function savedTab(): Tab {
  try {
    return globalThis.localStorage?.getItem(TAB_KEY) === "memory" ? "memory" : "disk";
  } catch {
    return "disk";
  }
}

function saveTab(tab: Tab) {
  try {
    globalThis.localStorage?.setItem(TAB_KEY, tab);
  } catch {
    // Storage throws in a sandboxed frame; the choice lasts while the page is open.
  }
}

/** The proposal target of the agent's memory card: `memory:` and a JSON array of group IDs, or of
 * `pid:<pid>` for the group a process is in. */
export const MEMORY_TARGET = "memory:";

const PID = "pid:";

/** The group in `groups` a memory card's `id` names: by its ID, or for `pid:<pid>` the group
 * listing that process, as the 20 largest of each group are listed. */
export function proposedGroup(groups: MemoryGroup[], id: string): MemoryGroup | undefined {
  const pid = id.startsWith(PID) ? Number(id.slice(PID.length)) : null;
  return groups.find((group) => group.id === id || (pid !== null && group.processes.some((process) => process.pid === pid)));
}

/** The group IDs a memory card's target names; null for any other target. */
export function proposedGroups(target: string): string[] | null {
  if (!target.startsWith(MEMORY_TARGET)) return null;
  try {
    const ids: unknown = JSON.parse(target.slice(MEMORY_TARGET.length));
    return Array.isArray(ids) && ids.every((id) => typeof id === "string") ? ids : null;
  } catch {
    return null;
  }
}

/** Whether a stop is under way. */
export const stopRuns = (stopping: MemoryStopping | null) => stopping !== null && stopping.finished_at === null;

/** The IDs of the groups `stopping` stopped. */
export const stoppedIds = (stopping: MemoryStopping | null): string[] => stopping?.items.filter((item) => item.state === "stopped").map((item) => item.id) ?? [];

/** Whether the reader asked for less motion: then the map drops a removed item at once. */
export const reducedMotion = () => typeof globalThis.matchMedia === "function" && globalThis.matchMedia("(prefers-reduced-motion: reduce)").matches;

/** The states of an item that left the disk, or went to the Trash or Prompting Time's holding
 * folder. */
const WENT = ["deleted", "trashed", "held"];

/** The arguments of chat-send for a new chat with `text`, running `choice`. */
export function newChatArgs(text: string, choice: AgentChoice): string[] {
  return [
    "--new",
    `--ai=${choice.ai}`,
    ...(choice.model ? [`--model=${choice.model}`] : []),
    ...(choice.effort ? [`--effort=${choice.effort}`] : []),
    ...(choice.context_budget ? [`--context-budget=${choice.context_budget}`] : []),
    text,
  ];
}

/** The arguments of chat-list for the chats whose title holds `query`, the page after `before`. */
export function listArgs(query: string, before: string | null): string[] {
  return [...(query ? ["--query", query] : []), ...(before ? ["--before", before] : [])];
}

/** The item IDs a proposal's target names, `select:` and a JSON array of them; null for any
 * other target. */
export function proposedIds(target: string): string[] | null {
  if (!target.startsWith("select:")) return null;
  try {
    const ids: unknown = JSON.parse(target.slice("select:".length));
    return Array.isArray(ids) && ids.every((id) => typeof id === "string") ? ids : null;
  } catch {
    return null;
  }
}

/** The arguments of chat-answer for `reply` to `request`. */
export function answerArgs(request: string, reply: ChatReply): string[] {
  const answer = "option" in reply ? ["--option", reply.option, ...(reply.guidance ? ["--guide", reply.guidance] : [])] : reply.answers.flatMap((text) => ["--answer", text]);
  return ["--request", request, ...answer];
}

/** How many of a chat's items the page reads at a time: the newest at first and on each change,
 * then older ones as the reader asks (eevee-chat's `WINDOW_DEFAULT`). */
export const CHAT_WINDOW = 80;

/** The most items one `chat-read` returns (eevee-chat's `WINDOW_MAX`). */
export const CHAT_WINDOW_MAX = 500;

/**
 * The chat `held` with the items of the window `read` put in by seq (an item changes in place,
 * keeping its seq, so the read's replaces the held one): one run of items from the oldest held or
 * read to the newest. A read of another chat, or a window that doesn't meet the items held, as when
 * more than a window's items came between two reads, is the chat alone. The chat's state (status,
 * queue, level) is the read's, or with `keepHead` the held one's, for an older window read while
 * newer reads may have landed.
 */
export function mergeChat(held: ChatResponse | null, read: ChatResponse, keepHead = false): ChatResponse {
  const was = held !== null && held.chat_id === read.chat_id ? held.chat : null;
  const got = read.chat;
  if (!was || !got || !held) return read;
  const wasEnd = was.first_seq + was.items.length;
  const gotEnd = got.first_seq + got.items.length;
  if (got.first_seq > wasEnd || gotEnd < was.first_seq) return read;
  const first = Math.min(was.first_seq, got.first_seq);
  const end = Math.max(wasEnd, gotEnd);
  const items = [];
  for (let seq = first; seq < end; seq++) items.push(seq >= got.first_seq && seq < gotEnd ? got.items[seq - got.first_seq] : was.items[seq - was.first_seq]);
  const head = keepHead ? held : read;
  const chat = keepHead ? was : got;
  return { ...head, chat: { ...chat, items, first_seq: first, has_older: first > 0, has_newer: end < chat.total, total: chat.total } };
}

/** The arguments of chat-read for the window of `limit` items before `before`, or the newest, of
 * the chat `item` names, or the current one. */
export function windowArgs(limit: number, before: number | null = null, item: string | null = null): string[] {
  return [...(item ? ["--item", item] : []), ...(before !== null ? ["--before", String(before)] : []), "--limit", String(limit)];
}

export interface PageState {
  /** The newest scan and whether Trubbish runs, or null until first read. */
  view: ViewResponse | null;
  /** Why the last read failed, or null. */
  loadError: string | null;
  /** The folders shown open, by path; each root starts open. */
  open: Record<string, boolean>;
  /** What became of the last Scan now, Start, Keep, or Stop keeping, or null. */
  action: { state: "running" | "failed"; words: string } | null;
  /** The view of the items shown. */
  itemView: View;
  /** The item whose checks show, by ID, or null. */
  openItem: string | null;
  /** The item or folder a disk map tile pointed to, marked in the lists: an item's ID, or a
   * folder's path in the size list; or null. */
  current: string | null;
  /** The clean under way, or the last one until its summary is dismissed; null when none. */
  cleaning: Cleaning | null;
  /** The chat the page shows, or null until first read: its newest `CHAT_WINDOW` items, and the
   * older ones the reader asked for (`loadOlder`), one run by seq. */
  chat: ChatResponse | null;
  /** Why the last chat action failed, or null. */
  chatError: string | null;
  /** The items Add to selection just checked, highlighted for a moment. */
  highlighted: string[];
  /** What Prompting Time's storage helper holds for Trubbish, or null until first read. */
  held: HeldResponse | null;
  /** What became of the last Put back, or of reading what's held, or null. */
  heldAction: { state: "running" | "failed"; words: string } | null;
  /** What the running scan has counted so far, or null when none runs or it wrote nothing yet. */
  scanProgress: ScanProgress | null;
  /** When the page read `scanProgress`, milliseconds since 1970, so its elapsed time goes on
   * between Trubbish's writes. */
  scanProgressAt: number;
  /** Each opened item's folders (`item-tree`), by the item's ID, read again with each view. */
  trees: Record<string, ItemTreeResponse>;
  /** Whether All items, the list with its tree and Clean, shows open; closed at first. */
  listOpen: boolean;
  /** What the clean shown removed a moment ago, by ID: the map shows each as freed for
   * `FREED_MS`, then lays out without it. */
  justFreed: string[];
  /** The left column's tab, Disk or Memory, as Matt chose it last. */
  tab: Tab;
  /** Whether the Ask tab shows, which the page has only in a narrow pane, where the chat has a tab
   * of its own rather than sitting beside the page; false at first, and kept for this visit only. */
  asking: boolean;
  /** What uses memory now and in the last 24 h, or null until first read. */
  memory: MemoryResponse | null;
  /** Why the last read of memory failed, or null. */
  memoryError: string | null;
  /** What became of the last Stop, or null. */
  memoryAction: { state: "running" | "failed"; words: string } | null;
  /** Whether All groups shows open; closed at first. */
  groupsOpen: boolean;
  /** What All groups is sorted by; memory at first. Kept here so each read of memory keeps it. */
  memorySort: MemorySort;
  /** The group a memory map tile pointed to, marked in All groups, or null. */
  memoryCurrent: string | null;
  /** What the stop shown stopped a moment ago, by ID: the memory map shows each as freed for
   * `FREED_MS`, then lays out without it. */
  justStopped: string[];
}

/** The start of a selection's ID that takes only the old files of an item or a folder in one, as
 * `clean` takes it (`clean::OLD_FILES`). */
export const OLD_FILES = "old-files:";

/** The most items one clean takes: Prompting Time passes a page's call at most 64 arguments. */
export const MAX_CLEAN = 64;

/** Whether the item left the disk in this clean, so its row leaves the list. */
export const gone = (cleaning: Cleaning | null, id: string) => cleaning?.items.some((item) => item.id === id && WENT.includes(item.state)) ?? false;

/** The IDs of what `cleaning` removed, or moved to the Trash or to be held. */
export const wentIds = (cleaning: Cleaning | null): string[] => cleaning?.items.filter((item) => WENT.includes(item.state)).map((item) => item.id) ?? [];

export type PageStore = ReturnType<typeof createPageStore>;

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

/**
 * The page's state, read from Trubbish through Prompting Time with page protocol 2: `view`, which
 * prints the newest scan, when the page is ready and whenever files in Trubbish's state folder
 * change, such as a new scan or one starting. Prompting Time runs a page's calls at once, so two
 * reads can answer in either order; an answer older than one already shown is dropped.
 */
export function createPageStore(link: HostLink) {
  const [state, setState] = createStore<PageState>({ view: null, loadError: null, open: {}, action: null, itemView: "can_be_deleted", openItem: null, current: null, cleaning: null, chat: null, chatError: null, highlighted: [], held: null, heldAction: null, scanProgress: null, scanProgressAt: 0, trees: {}, listOpen: false, justFreed: [], tab: savedTab(), asking: false, memory: null, memoryError: null, memoryAction: null, groupsOpen: false, memorySort: "memory", memoryCurrent: null, justStopped: [] });
  // The newest scan's items by ID, for what looks up the items it names, such as the agent's cards.
  const itemsById = createMemo(() => new Map((state.view?.scan?.items ?? []).map((item) => [item.id, item])));
  // The checked items' IDs. The page keeps them, not the list, so they stay checked in every view.
  const [selected, setSelected] = createSignal<ReadonlySet<string>>(new Set());
  // The groups checked in All groups, apart from the disk's items.
  const [groupsSelected, setGroupsSelected] = createSignal<ReadonlySet<string>>(new Set());
  /**
   * `ids` without a folder from an item's tree that its own item, or a checked folder between, holds:
   * it goes with that one, and its box, disabled while held (`ItemTree`'s `holder`, which looks no
   * further up than the folder's item), couldn't be unchecked, so it leaves the selection rather than
   * being counted and cleaned twice. Items and old files keep their own boxes, which stay enabled, so
   * they stay.
   */
  const unheld = (ids: ReadonlySet<string>): Set<string> => {
    const items = (state.view?.scan?.items ?? []).map((item) => item.id);
    const itemOf = (id: string) => items.filter((item) => id.startsWith(`${item}/`)).sort((a, b) => b.length - a.length)[0];
    const held = (id: string) => {
      if (id.startsWith(OLD_FILES) || items.includes(id)) return false;
      const item = itemOf(id);
      return item !== undefined && [...ids].some((other) => other !== id && id.startsWith(`${other}/`) && (other === item || other.startsWith(`${item}/`)));
    };
    return new Set([...ids].filter((id) => !held(id)));
  };
  let started = 0;
  let shown = 0;
  let cleaningStarted = 0;
  let cleaningShown = 0;
  let chatStarted = 0;
  let chatShown = 0;
  let heldStarted = 0;
  let heldShown = 0;
  let progressStarted = 0;
  let progressShown = 0;
  /** Each item's `item-tree` reads, by the item's ID, as `started` and `shown` count `view`'s. */
  const treeStarted: Record<string, number> = {};
  const treeShown: Record<string, number> = {};
  /** The agent's last view change the page has seen, so each one switches the list once; the one
   * the first read finds is from before the page opened. */
  let agentViewSeen: string | null | undefined = undefined;
  let unhighlight: ReturnType<typeof setTimeout> | undefined;
  /** The next read of a running clean's progress: the page reads it about once a second while a
   * clean runs, so the map and free space keep up even when a change notice is missed. */
  let cleaningPoll: ReturnType<typeof setTimeout> | undefined;
  let memoryStarted = 0;
  let memoryShown = 0;
  /** How many memory-stop calls are under way: Prompting Time's confirmation, then the stop itself,
   * which the call waits for, so memory is read every `MEMORY_STOPPING_POLL_MS` meanwhile. */
  let stopsCalled = 0;
  /** The next read of memory: every `MEMORY_POLL_MS` while the page shows, on either tab, so the
   * Memory tab can say a warning; every `MEMORY_STOPPING_POLL_MS` while a stop runs. */
  let memoryPoll: ReturnType<typeof setTimeout> | undefined;
  const hidden = () => typeof document !== "undefined" && document.visibilityState === "hidden";
  const onVisible = () => {
    if (!hidden()) readMemory();
  };

  /** Reads what changed: the clean's progress, the scan's, and the chat each on their own, so
   * their frequent changes don't read the whole scan again each time. A scan starting or ending
   * (`scanning`) reads both the view and the scan's progress. */
  const host = connectHost(link, {
    changed: (files) => {
      const isClean = (file: string) => file.startsWith("clean/");
      const isChat = (file: string) => file === "chat" || file.startsWith("chats/");
      // `scan-progress.json`, and the temporary file Trubbish renames over it.
      const isScanProgress = (file: string) => file.startsWith("scan-progress.json");
      // Memory's samples and its stop's progress, which the page reads on its own timer.
      const isMemory = (file: string) => file.startsWith("memory");
      if (files === null || files.length === 0 || files.some((file) => !isClean(file) && !isChat(file) && !isScanProgress(file) && !isMemory(file))) read();
      // Memory's files change every 10 s, so the timer reads them; but after a read failed, as when
      // now.json is from a build before this one, the sampler's next write reads it again.
      if (files === null || (state.memoryError !== null && files.some(isMemory))) readMemory();
      if (files === null || files.some(isClean)) readCleaning();
      // settings.toml holds chat_level, which the chat's chip shows.
      if (files === null || files.some((file) => isChat(file) || file === "settings.toml")) readChat();
      if (files === null || files.some((file) => isScanProgress(file) || file === "scanning")) readScanProgress();
    },
  });
  /** Reads through the host without piling up identical reads, as change notices come faster than
   * a read answers while the agent writes. */
  const reader = createReader(host);

  function readScanProgress() {
    const number = ++progressStarted;
    (reader.read("scan-progress") as Promise<ScanProgressResponse>).then(
      ({ progress }) => {
        if (number < progressShown) return;
        progressShown = number;
        // No progress while the view still says a scan runs, as when the read falls between
        // Trubbish's writes, keeps the last: dropping it would close the scan's Details. The view
        // saying the scan ended drops it (`read`).
        if (progress === null && state.view?.scanning_since) return;
        setState((s) => {
          s.scanProgress = progress;
          s.scanProgressAt = Date.now();
        });
      },
      // Progress that can't be read leaves the page saying a scan runs, without its counts.
      () => undefined,
    );
  }

  /** Puts the chats `reads` printed, windows of it, oldest last, into the chat shown (`mergeChat`),
   * unless a newer read or action is shown. Reconciled, not replaced, so the conversation redraws
   * only the items that changed. */
  function showChat(number: number, ...reads: ChatResponse[]) {
    if (number < chatShown) return;
    chatShown = number;
    const held = state.chat ? snapshot(state.chat) : null;
    const chat = reads.reduce<ChatResponse | null>((merged, read) => mergeChat(merged, read), held)!;
    setState((s) => {
      if (s.chat && s.chat.chat_id === chat.chat_id) reconcile(chat, "id")(s.chat);
      else s.chat = chat;
    });
  }

  /**
   * Reads the chat again: its newest `CHAT_WINDOW` items, and the older items the page holds of it,
   * since an answered approval or a finished step changes in place; at most `CHAT_WINDOW_MAX` a
   * read, as eevee-chat's use-eevee skill says. Without older items held, one read.
   */
  function readChat() {
    const number = ++chatStarted;
    (async () => {
      const newest = (await reader.read("chat-read", windowArgs(CHAT_WINDOW))) as ChatResponse;
      const reads = [newest];
      const held = state.chat?.chat;
      const id = newest.chat_id;
      if (held && id !== null && state.chat?.chat_id === id && newest.chat) {
        // From the newest window down to the oldest item held, while they meet.
        for (let before = newest.chat.first_seq; before > held.first_seq && before <= held.first_seq + held.items.length; ) {
          const limit = Math.min(CHAT_WINDOW_MAX, before - held.first_seq);
          reads.push((await reader.read("chat-read", windowArgs(limit, before, id))) as ChatResponse);
          before -= limit;
        }
      }
      showChat(number, ...reads);
    })().catch((error) =>
      setState((s) => {
        s.chatError = message(error);
      }),
    );
  }

  /** Reads the `CHAT_WINDOW` items before the oldest the page holds of the chat shown, for the
   * conversation's Show older (Ditto's AgentChat `onLoadOlder`); rejects when the read fails, after
   * saying why. */
  async function loadOlderChat() {
    const id = state.chat?.chat_id;
    const held = state.chat?.chat;
    if (!id || !held?.has_older) return;
    try {
      const older = (await reader.read("chat-read", windowArgs(CHAT_WINDOW, held.first_seq, id))) as ChatResponse;
      if (state.chat?.chat_id !== id) return;
      const chat = mergeChat(snapshot(state.chat), older, true);
      setState((s) => {
        if (s.chat) reconcile(chat, "id")(s.chat);
      });
    } catch (error) {
      setState((s) => {
        s.chatError = message(error);
      });
      throw error;
    }
  }

  /** Runs the chat action `action`, which prints the chat. An answer goes through Prompting
   * Time's confirmation; a cancelled one changes nothing. */
  async function chatAct(action: string, args: string[] = []): Promise<boolean> {
    const number = ++chatStarted;
    const item = state.chat?.chat_id;
    // chat-send and chat-choose name the chat themselves: a new chat and the next chat's choice
    // have none; chat-open names the chat to show.
    const withItem = item && !["chat-send", "chat-choose", "chat-open"].includes(action) ? ["--item", item, ...args] : args;
    setState((s) => {
      s.chatError = null;
    });
    try {
      const printed = await host.call(action, withItem);
      if (action === "chat-answer") readChat();
      else showChat(number, printed as ChatResponse);
      return true;
    } catch (error) {
      if (error instanceof CallError && error.failure.stage === "cancelled") return false;
      setState((s) => {
        s.chatError = message(error);
      });
      return false;
    }
  }

  function readCleaning() {
    const number = ++cleaningStarted;
    (reader.read("clean-progress") as Promise<CleanProgressResponse>).then(
      ({ cleaning }) => {
        if (number < cleaningShown) return;
        cleaningShown = number;
        // What this clean removed since the last read, which the map shows as freed for a
        // moment; nothing on the first read, nor with less motion asked for.
        const before = state.cleaning;
        const fresh =
          before !== null && cleaning !== null && before.started_at === cleaning.started_at && !reducedMotion() ? wentIds(cleaning).filter((id) => !wentIds(before).includes(id)) : [];
        setState((s) => {
          s.cleaning = cleaning;
          s.justFreed = [...s.justFreed.filter((id) => cleaning?.items.some((item) => item.id === id)), ...fresh];
        });
        if (fresh.length > 0)
          setTimeout(
            () =>
              setState((s) => {
                s.justFreed = s.justFreed.filter((id) => !fresh.includes(id));
              }),
            FREED_MS,
          );
        clearTimeout(cleaningPoll);
        cleaningPoll = cleaning !== null && cleaning.finished_at === null ? setTimeout(readCleaning, CLEANING_POLL_MS) : undefined;
        // A finished clean may have held items.
        if (cleaning?.finished_at) readHeld();
        // An item this clean removed leaves the selection; the rest stay selected.
        const kept = [...selected()].filter((id) => !gone(cleaning, id));
        if (kept.length < selected().size) setSelected(new Set(kept));
      },
      (error) =>
        setState((s) => {
          s.loadError = message(error);
        }),
    );
  }

  /** Reads what uses memory, then reads it again after `MEMORY_POLL_MS`, or `MEMORY_STOPPING_POLL_MS`
   * while a stop is asked for or runs; while the page is hidden it waits until the page shows again. */
  function readMemory() {
    const number = ++memoryStarted;
    const again = () => {
      clearTimeout(memoryPoll);
      const wait = stopsCalled > 0 || stopRuns(state.memory?.stopping ?? null) ? MEMORY_STOPPING_POLL_MS : MEMORY_POLL_MS;
      memoryPoll = setTimeout(() => (hidden() ? again() : readMemory()), wait);
    };
    (reader.read("memory") as Promise<MemoryResponse>).then(
      (memory) => {
        if (number < memoryShown) return again();
        memoryShown = number;
        // What this stop stopped since the last read, which the map shows as freed for a moment;
        // nothing on the first read, nor with less motion asked for.
        const before = state.memory?.stopping ?? null;
        const now = memory.stopping;
        const fresh = before !== null && now !== null && before.started_at === now.started_at && !reducedMotion() ? stoppedIds(now).filter((id) => !stoppedIds(before).includes(id)) : [];
        setState((s) => {
          s.memory = memory;
          s.memoryError = null;
          s.justStopped = [...s.justStopped.filter((id) => now?.items.some((item) => item.id === id)), ...fresh];
        });
        if (fresh.length > 0)
          setTimeout(
            () =>
              setState((s) => {
                s.justStopped = s.justStopped.filter((id) => !fresh.includes(id));
              }),
            FREED_MS,
          );
        // A group that ended, or that can't be stopped now, leaves the selection.
        const still = new Set(memory.groups.filter((group) => group.verdict.is !== "never").map((group) => group.id));
        const kept = [...groupsSelected()].filter((id) => still.has(id) && !stoppedIds(now).includes(id));
        if (kept.length < groupsSelected().size) setGroupsSelected(new Set(kept));
        again();
      },
      (error) => {
        setState((s) => {
          s.memoryError = message(error);
        });
        again();
      },
    );
  }

  /** Reads what Prompting Time's storage helper holds, which no file of Trubbish's says, so after a
   * clean and a Put back rather than on its files' changes. */
  function readHeld() {
    const number = ++heldStarted;
    (reader.read("held") as Promise<HeldResponse>).then(
      (held) => {
        if (number < heldShown) return;
        heldShown = number;
        setState((s) => {
          s.held = held;
        });
      },
      (error) =>
        setState((s) => {
          s.heldAction = { state: "failed", words: message(error) };
        }),
    );
  }

  function read() {
    const number = ++started;
    (reader.read("view") as Promise<ViewResponse>).then(
      (view) => {
        if (number < shown) return;
        shown = number;
        const agentView = view.agent_view;
        setState((s) => {
          // Reconciled, not replaced: what the new scan didn't change keeps its place in the
          // store, so the map, the lists, and the totals redraw only what changed, and a view read
          // again unchanged, as after keep.json changes, redraws nothing.
          if (s.view) reconcile(view, "id")(s.view);
          else s.view = view;
          s.loadError = null;
          if (view.scanning_since === null) s.scanProgress = null;
          // The agent's filter_view switches the list once, when it changes after the page opened.
          if (agentView && agentViewSeen !== undefined && agentView.at !== agentViewSeen) s.itemView = agentView.view;
        });
        agentViewSeen = agentView?.at ?? null;
        // An item the newest scan no longer offers, gone or now in use, can't stay selected. A
        // folder in an item stays until its item's folders, read again now, say whether it does.
        const scanned = view.scan?.items ?? [];
        const still = new Set(scanned.filter(offered).map((item) => item.id));
        const inItem = (id: string) => scanned.some((item) => id.startsWith(`${item.id}/`));
        // Old files stay selected while the view offers them for their item, or, for a folder in
        // one, until its item's folders say.
        const stays = (id: string) => {
          if (!id.startsWith(OLD_FILES)) return still.has(id) || (!scanned.some((item) => item.id === id) && inItem(id));
          const path = id.slice(OLD_FILES.length);
          const item = scanned.find((item) => item.id === path);
          return item ? !!item.old_files : inItem(path);
        };
        const kept = [...selected()].filter(stays);
        if (kept.length < selected().size) setSelected(new Set(kept));
        const ids = new Set(scanned.map((item) => item.id));
        setState((s) => {
          for (const id of Object.keys(s.trees)) if (!ids.has(id)) delete s.trees[id];
        });
        for (const id of Object.keys(state.trees)) readTree(id);
      },
      (error) =>
        setState((s) => {
          s.loadError = message(error);
        }),
    );
  }

  /** Reads the folders in the item `id`, which its row shows open; a folder selected in it that
   * it no longer offers leaves the selection. */
  function readTree(id: string) {
    const number = (treeStarted[id] = (treeStarted[id] ?? 0) + 1);
    (reader.read("item-tree", [id]) as Promise<ItemTreeResponse>).then(
      (tree) => {
        if (number < (treeShown[id] ?? 0)) return;
        treeShown[id] = number;
        setState((s) => {
          s.trees[id] = tree;
        });
        const offeredHere = new Set(tree.tree ? offeredNodes(tree.tree).map((node) => node.path) : []);
        const oldHere = new Set(tree.tree ? oldFilesNodes(tree.tree).map((node) => `${OLD_FILES}${node.path}`) : []);
        const kept = [...selected()].filter((chosen) =>
          chosen.startsWith(OLD_FILES)
            ? !chosen.startsWith(`${OLD_FILES}${id}/`) || oldHere.has(chosen)
            : !chosen.startsWith(`${id}/`) || offeredHere.has(chosen) || state.view?.scan?.items.some((item) => item.id === chosen),
        );
        if (kept.length < selected().size) setSelected(new Set(kept));
      },
      (error) =>
        setState((s) => {
          s.action = { state: "failed", words: message(error) };
        }),
    );
  }

  /** Runs `step`, showing it as running and then its failure, if any. */
  async function act(words: string, step: () => Promise<unknown>) {
    setState((s) => {
      s.action = { state: "running", words };
    });
    try {
      await step();
      setState((s) => {
        s.action = null;
      });
    } catch (error) {
      setState((s) => {
        s.action = { state: "failed", words: message(error) };
      });
    }
    read();
  }

  return {
    state,
    /** The newest scan's item `id` names, if it has one. */
    item: (id: string): Item | undefined => itemsById().get(id),
    /** Whether the folder at `path` shows what's in it; `root` folders start open. */
    isOpen: (path: string, root: boolean) => state.open[path] ?? root,
    toggle: (path: string, root: boolean) => {
      const next = !(state.open[path] ?? root);
      setState((s) => {
        s.open[path] = next;
      });
    },
    /** Opens or closes All items. */
    showList: (open: boolean) =>
      setState((s) => {
        s.listOpen = open;
      }),
    setItemView: (view: View) =>
      setState((s) => {
        s.itemView = view;
      }),
    openItem: (id: string | null) =>
      setState((s) => {
        s.openItem = id;
      }),
    /** The checked items' IDs, across every view, and the folders checked in items' trees. */
    selected,
    /** Reads the folders in the item `id` (`item-tree`), for its open row. */
    readTree,
    /** The folders checked in items' trees, each the node its item's tree read last lists. */
    selectedFolders: (): TreeNode[] => {
      const chosen = selected();
      return Object.values(state.trees).flatMap((tree) => (tree.tree ? offeredNodes(tree.tree).filter((node) => chosen.has(node.path)) : []));
    },
    /** The old files checked, of items and of folders in their trees, each with what cleaning
     * them frees by the scan, under its selection's ID (`OLD_FILES`). */
    selectedOldFiles: (): { id: string; private: number }[] => {
      const chosen = selected();
      const items = (state.view?.scan?.items ?? []).flatMap((item) => (item.old_files ? [{ id: `${OLD_FILES}${item.id}`, private: item.old_files.private }] : []));
      const folders = Object.values(state.trees).flatMap((tree) => (tree.tree ? oldFilesNodes(tree.tree).map((node) => ({ id: `${OLD_FILES}${node.path}`, private: node.old_files!.private })) : []));
      return [...items, ...folders].filter((one) => chosen.has(one.id));
    },
    setSelected: (ids: Set<string>) => setSelected(unheld(ids)),
    /**
     * Marks what a disk map tile stands for in the lists: an item's row, switching to its verdict's
     * view when the one shown leaves it out, or a folder in the size list, opening the folders
     * above it.
     */
    point: (id: string, item: Item | undefined) =>
      setState((s) => {
        s.current = id;
        s.listOpen = true;
        if (item) {
          if (!VIEWS.find((view) => view.value === s.itemView)?.shows(item)) s.itemView = item.written_recently ? "written_recently" : item.verdict.is === "kept" ? "in_use" : item.verdict.is;
          return;
        }
        for (let at = id.indexOf("/", 1); at > 0; at = id.indexOf("/", at + 1)) s.open[id.slice(0, at)] = true;
      }),
    /** Puts the item on the Keep list; its row reads Kept once Trubbish's files change. The reason
     * goes as one `--why=<text>` argument, so one starting with a dash isn't read as an option. */
    keep: (id: string, why: string) => act("Keeping it…", () => host.call("keep", [id, `--why=${why}`])),
    unkeep: (id: string) => act("Taking it off the Keep list…", () => host.call("unkeep", [id])),
    /** Asks Prompting Time to confirm cleaning `ids`, which it shows, then hands to Trubbish. A
     * cancelled confirmation leaves everything as it was. */
    clean: (ids: string[]) =>
      act("Asking Prompting Time to confirm…", async () => {
        try {
          await host.call("clean", ids);
        } catch (error) {
          if (error instanceof CallError && error.failure.stage === "cancelled") return;
          throw error;
        }
        readCleaning();
      }),
    /** Asks Prompting Time to confirm putting back what it holds as `heldId`, then moves it back. A
     * cancelled confirmation leaves it held. */
    putBack: async (heldId: string) => {
      setState((s) => {
        s.heldAction = { state: "running", words: "Asking Prompting Time to confirm…" };
      });
      try {
        await host.call("put-back", [heldId]);
        setState((s) => {
          s.heldAction = null;
        });
      } catch (error) {
        setState((s) => {
          s.heldAction = error instanceof CallError && error.failure.stage === "cancelled" ? null : { state: "failed", words: message(error) };
        });
      }
      readHeld();
    },
    /** Shows the Disk or the Memory tab, and keeps the choice for the next visit. */
    setTab: (tab: Tab) => {
      saveTab(tab);
      setState((s) => {
        s.tab = tab;
        s.asking = false;
      });
    },
    /** Shows the Ask tab, in a narrow pane. */
    ask: () => {
      setState((s) => {
        s.asking = true;
      });
    },
    /** The groups checked in All groups. */
    groupsSelected,
    setGroupsSelected: (ids: Set<string>) => setGroupsSelected(ids),
    /** Opens or closes All groups. */
    showGroups: (open: boolean) =>
      setState((s) => {
        s.groupsOpen = open;
      }),
    /** Sorts All groups by memory held or by CPU used now. */
    sortMemory: (by: MemorySort) =>
      setState((s) => {
        s.memorySort = by;
      }),
    /** Marks the group a memory map tile stands for in All groups, opening it. */
    pointGroup: (id: string) =>
      setState((s) => {
        s.memoryCurrent = id;
        s.groupsOpen = true;
      }),
    /** Asks Prompting Time to confirm stopping, or quitting, the groups `ids`, which it shows, then
     * hands to Trubbish. A cancelled confirmation leaves them running. */
    stopGroups: async (ids: string[]) => {
      setState((s) => {
        s.memoryAction = { state: "running", words: "Asking Prompting Time to confirm…" };
      });
      stopsCalled++;
      // The call returns only once the stop ends, so the next read comes soon, not in 10 s.
      readMemory();
      try {
        await host.call("memory-stop", ids);
        setState((s) => {
          s.memoryAction = null;
        });
      } catch (error) {
        setState((s) => {
          s.memoryAction = error instanceof CallError && error.failure.stage === "cancelled" ? null : { state: "failed", words: message(error) };
        });
      } finally {
        stopsCalled--;
      }
      readMemory();
    },
    /** Asks the agent `text` in a new chat, running what a new chat starts with; the chat beside
     * the page then shows it, or in a narrow pane the Ask tab, which it opens. */
    askAgent: (text: string) => {
      setState((s) => {
        s.asking = true;
      });
      return chatAct("chat-send", newChatArgs(text, state.chat?.next ?? FIRST_CHOICE));
    },
    /** Reads memory again, as Try again does after a read failed. */
    reloadMemory: () => readMemory(),
    /** Asks the clean to stop once the item it's on is done. */
    stopClean: () => act("Stopping once this item is done…", () => host.call("clean-stop").then(readCleaning)),
    /** Clears a finished clean's summary. */
    dismissClean: () => act("Dismissing…", () => host.call("clean-dismiss").then(readCleaning)),
    /**
     * Add to selection on the agent's proposal: checks each of `ids` the newest scan offers for
     * cleaning, keeping what was checked, shows Disk, highlights their rows for a moment, shows a view that
     * has them all when the one shown doesn't, and scrolls the first of them into view. Returns how
     * many it checked.
     */
    addToSelection: (ids: string[]) => {
      const offeredNow = (state.view?.scan?.items ?? []).filter((item) => offered(item) && ids.includes(item.id));
      if (offeredNow.length === 0) return 0;
      setSelected(unheld(new Set([...selected(), ...offeredNow.map((item) => item.id)])));
      clearTimeout(unhighlight);
      // The list is on Disk: show it, from Memory or from a narrow pane's Ask tab.
      saveTab("disk");
      setState((s) => {
        s.tab = "disk";
        s.asking = false;
        s.listOpen = true;
        s.highlighted = offeredNow.map((item) => item.id);
        const shownNow = VIEWS.find((view) => view.value === s.itemView)?.shows;
        if (!offeredNow.every((item) => shownNow?.(item))) {
          const verdicts = new Set(offeredNow.map((item) => item.verdict.is));
          s.itemView = verdicts.size > 1 ? "unused" : (offeredNow[0].verdict.is as View);
        }
      });
      unhighlight = setTimeout(
        () =>
          setState((s) => {
            s.highlighted = [];
          }),
        HIGHLIGHT_MS,
      );
      // Draw the view and the checks now, so the rows are there to scroll to; the list is the
      // largest first, so the first one checked is the highest.
      flush();
      const checked = new Set(offeredNow.map((item) => item.id));
      const row = [...document.querySelectorAll(".t-items [data-key]")].find((element) => checked.has(element.getAttribute("data-key") ?? ""));
      row?.scrollIntoView({ block: "center", behavior: "smooth" });
      return offeredNow.length;
    },
    /** The chat's actions, which AgentChat and the chat's header call; each prints the chat,
     * which the page shows, and says whether it did what it was asked. */
    chat: {
      /** Whether the chat shown has items older than those the page holds. */
      hasOlder: () => state.chat?.chat?.has_older ?? false,
      /** Reads the items before the oldest held (loadOlderChat). */
      loadOlder: () => loadOlderChat(),
      send: (text: string) => chatAct("chat-send", state.chat?.chat_id ? ["--item", state.chat.chat_id, text] : [text]),
      /** Starts a new chat with `text`, running `choice`. */
      newChat: (text: string, choice: AgentChoice) => chatAct("chat-send", newChatArgs(text, choice)),
      /** Chooses the model and effort the shown chat runs from its next message (with `forChat`),
       * and what a new chat starts with. */
      choose: (choice: AgentChoice, forChat: boolean) => chatAct("chat-choose", [...(forChat && state.chat?.chat_id ? ["--item", state.chat.chat_id] : []), JSON.stringify(choice)]),
      /** The models `ai` offers; `refresh` reads them from its CLI now. */
      choices: (ai: Ai, refresh: boolean) => host.call("chat-choices", refresh ? ["--refresh", ai] : [ai]) as Promise<AgentChoices>,
      /** A page of the past chats whose title holds `query`, newest first: the first, or the one
       * after `before`, a page's `next`. */
      list: (query: string, before: string | null) => host.call("chat-list", listArgs(query, before)) as Promise<ChatList>,
      /** Shows the chat `id` names, which the next message goes to. */
      open: (id: string) => chatAct("chat-open", [id]),
      /** Sets how the agent runs: Ask at once, through save-settings; Auto, which lets the AI's
       * own judgment run commands without asking, through `chat-level`, which Prompting Time
       * confirms. Reads the chat again, which says the level. */
      level: async (level: "ask" | "auto"): Promise<boolean> => {
        setState((s) => {
          s.chatError = null;
        });
        try {
          if (level === "ask") await host.call("save-settings", [JSON.stringify({ chat_level: "ask" })]);
          else await host.call("chat-level", ["auto"]);
          readChat();
          return true;
        } catch (error) {
          if (error instanceof CallError && error.failure.stage === "cancelled") return false;
          setState((s) => {
            s.chatError = message(error);
          });
          return false;
        }
      },
      steer: (message: { text: string } | { queued: string }) => chatAct("chat-steer", "text" in message ? [message.text] : ["--queue", message.queued]),
      stop: () => chatAct("chat-stop"),
      answer: (request: string, reply: ChatReply) => chatAct("chat-answer", answerArgs(request, reply)),
      queueEdit: (id: string, text: string) => chatAct("chat-queue-edit", ["--queue", id, text]),
      queueRemove: (id: string) => chatAct("chat-queue-remove", ["--queue", id]),
      queueResume: () => chatAct("chat-queue-resume"),
    },
    /** Reads the newest scan again, as Try again does after a read failed. */
    reload: () => read(),
    /** Asks the running Trubbish to scan now; the new scan shows once its file is written. */
    scanNow: () => act("Asking Trubbish to scan…", () => host.call("scan-now")),
    /** Asks Prompting Time to start Trubbish, which waits for Scan now before it scans. */
    start: () => act("Starting Trubbish…", () => host.start()),
    /** Tells Prompting Time the page listens; it then sends the theme. */
    ready: () => {
      host.ready();
      read();
      readScanProgress();
      readCleaning();
      readChat();
      readHeld();
      readMemory();
      document.addEventListener("visibilitychange", onVisible);
    },
    dispose: () => {
      clearTimeout(unhighlight);
      clearTimeout(cleaningPoll);
      clearTimeout(memoryPoll);
      document.removeEventListener("visibilitychange", onVisible);
      host.close();
    },
  };
}

