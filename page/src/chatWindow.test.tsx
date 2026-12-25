import { fireEvent, waitFor, within } from "@testing-library/dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { onSettled } from "solid-js";
import { createFakeHost, type HostLink } from "solid-ditto/plugin-page";
import type { ChatResponse, ChatWindow } from "./api.gen";
import { App } from "./App";
import { home, items, memoryOf, scanOf, viewOf } from "./fixtures";
import { CHAT_WINDOW, createPageStore, mergeChat, type PageStore } from "./store";
import { render } from "./test/render";

const ID = "0123456789abcdef0123456789abcdef";
type Message = ChatWindow["items"][number];
const message = (seq: number, text = `message ${seq}`): Message => ({ kind: "user", id: `u${seq}`, text, at: seq });

/** The chat response holding `items` from seq `first` of a chat of `total`. */
function windowOf(items: Message[], first: number, total: number, id = ID): ChatResponse {
  return {
    format: 1,
    chat_id: id,
    ai: "devin",
    model: null,
    effort: null,
    context_budget: null,
    next: { ai: "devin" },
    level: "auto",
    chat: { format: 1, id, status: "idle", items, queue: [], queue_held: false, context: null, first_seq: first, has_older: first > 0, has_newer: first + items.length < total, total },
  };
}

const seqs = (chat: ChatResponse | null) => (chat?.chat?.items ?? []).map((item) => (item.kind === "user" ? item.text : item.id));

describe("mergeChat", () => {
  it("puts a window's items in by seq, the read's replacing the held, into one run", () => {
    const held = windowOf([message(0), message(1), message(2)], 0, 3);
    const read = windowOf([message(2, "edited"), message(3)], 2, 4);
    const merged = mergeChat(held, read);
    expect(seqs(merged)).toEqual(["message 0", "message 1", "edited", "message 3"]);
    expect(merged.chat).toMatchObject({ first_seq: 0, has_older: false, has_newer: false, total: 4 });
  });

  it("puts an older window in front, keeping the held chat's state when asked", () => {
    const held = { ...windowOf([message(2), message(3)], 2, 4), level: "ask" as const };
    const older = windowOf([message(0), message(1)], 0, 4);
    const merged = mergeChat(held, older, true);
    expect(seqs(merged)).toEqual(["message 0", "message 1", "message 2", "message 3"]);
    expect(merged.level).toBe("ask");
    expect(merged.chat).toMatchObject({ first_seq: 0, has_older: false, has_newer: false, total: 4 });
  });

  it("takes the read alone for another chat or a window that doesn't meet the items held", () => {
    const held = windowOf([message(0), message(1)], 0, 2);
    expect(mergeChat(held, windowOf([message(0)], 0, 1, "f".repeat(32)))).toEqual(windowOf([message(0)], 0, 1, "f".repeat(32)));
    const far = windowOf([message(5)], 5, 6);
    expect(mergeChat(held, far)).toBe(far);
  });
});

/** A fake Trubbish holding a chat of `fake.items`, whose chat-read reads windows of it as
 * eevee-chat does, keeping each chat-read's arguments. */
function longChat(count: number) {
  const fake = { items: Array.from({ length: count }, (_, seq) => message(seq)), reads: [] as string[][] };
  const arg = (args: string[], name: string) => (args.includes(name) ? Number(args[args.indexOf(name) + 1]) : null);
  const actions = {
    view: () => viewOf(scanOf([home], { items })),
    "scan-progress": () => ({ format: 1, progress: null }),
    "clean-progress": () => ({ cleaning: null }),
    held: () => ({ available: false, entries: [] }),
    memory: () => memoryOf(),
    "chat-list": () => ({ chats: [], next: null }),
    "chat-choices": (args: string[]) => ({ ai: args.at(-1), stale: false, families: [] }),
    "chat-read": (args: string[]) => {
      fake.reads.push(args);
      const total = fake.items.length;
      const end = Math.min(arg(args, "--before") ?? total, total);
      const first = Math.max(0, end - (arg(args, "--limit") ?? total));
      return windowOf(fake.items.slice(first, end), first, total);
    },
  };
  return { fake, actions };
}

/** Renders the page on a fake host answering `actions`, giving its store. */
function renderStore(actions: Record<string, (args: string[]) => unknown>) {
  const host = createFakeHost({ actions });
  const link: HostLink = {
    post: (sent) => queueMicrotask(() => host.post(structuredClone(sent))),
    listen: (receive) => host.listen((data) => queueMicrotask(() => receive(data))),
  };
  let store!: PageStore;
  const container = render(() => {
    store = createPageStore(link);
    onSettled(() => {
      store.ready();
      return store.dispose;
    });
    return <App store={store} />;
  });
  return { host, container, store };
}

beforeEach(() => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => undefined, removeItem: () => undefined });
  Element.prototype.scrollIntoView = () => undefined;
});

describe("a long chat", () => {
  it("reads only the newest window, then older items as asked, and reads both again on a change, keeping what didn't change", async () => {
    const { fake, actions } = longChat(200);
    const { host, container, store } = renderStore(actions);
    await waitFor(() => expect(store.state.chat?.chat?.first_seq).toBe(200 - CHAT_WINDOW));
    expect(fake.reads[0]).toEqual(["--limit", String(CHAT_WINDOW)]);
    expect(store.chat.hasOlder()).toBe(true);
    await within(container).findByText("message 199");
    expect(within(container).queryByText("message 0")).toBeNull();

    await store.chat.loadOlder();
    expect(fake.reads.at(-1)).toEqual(["--item", ID, "--before", "120", "--limit", String(CHAT_WINDOW)]);
    expect(store.state.chat?.chat).toMatchObject({ first_seq: 40, has_older: true, total: 200 });
    const unchanged = store.state.chat!.chat!.items[110];

    // An older item changes in place and a new one comes: the newest window, then the older items held.
    fake.items[50] = message(50, "edited");
    fake.items.push(message(200));
    fake.reads.length = 0;
    host.send({ type: "changed", files: [`chats/${ID}/items.jsonl`] });
    await waitFor(() => expect(store.state.chat?.chat?.total).toBe(201));
    await waitFor(() => expect(store.state.chat!.chat!.items[10]).toMatchObject({ text: "edited" }));
    expect(fake.reads).toEqual([
      ["--limit", String(CHAT_WINDOW)],
      ["--item", ID, "--before", "121", "--limit", "81"],
    ]);
    expect(store.state.chat?.chat).toMatchObject({ first_seq: 40, has_older: true, has_newer: false });
    expect(store.state.chat!.chat!.items).toHaveLength(161);
    // Reconciled: an item that didn't change is the same object in the store.
    expect(store.state.chat!.chat!.items[110]).toBe(unchanged);
  });

  it("reads the items before the oldest shown when the reader asks AgentChat for older messages, and shows them", async () => {
    const { fake, actions } = longChat(200);
    const { container } = renderStore(actions);
    const chat = within(container);
    await chat.findByText("message 199");
    expect(chat.queryByText("message 119")).toBeNull();

    fireEvent.click(await chat.findByRole("button", { name: "Show older messages" }));
    await chat.findByText("message 119");
    expect(fake.reads.at(-1)).toEqual(["--item", ID, "--before", "120", "--limit", String(CHAT_WINDOW)]);
    expect(chat.getByText("message 40")).toBeInTheDocument();
    expect(chat.queryByText("message 39")).toBeNull();
  });

  it("reads once more, not once per notice, for change notices that come while a read runs", async () => {
    const { fake, actions } = longChat(10);
    const { host, store } = renderStore(actions);
    await waitFor(() => expect(store.state.chat?.chat?.total).toBe(10));
    fake.reads.length = 0;
    for (let i = 0; i < 5; i++) host.send({ type: "changed", files: [`chats/${ID}/items.jsonl`] });
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(fake.reads).toHaveLength(2);
  });

  it("reads nothing when only memory's samples change, which the page reads on its own timer", async () => {
    const { fake, actions } = longChat(10);
    let views = 0;
    const { host, store } = renderStore({ ...actions, view: () => (views++, actions.view()) });
    await waitFor(() => expect(store.state.chat?.chat?.total).toBe(10));
    await waitFor(() => expect(store.state.view).not.toBeNull());
    const [reads, viewed] = [fake.reads.length, views];
    host.send({ type: "changed", files: ["memory/now.json", "memory/samples.jsonl"] });
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect([fake.reads.length, views]).toEqual([reads, viewed]);
  });

  it("keeps the scan's unchanged items as they were when the view is read again", async () => {
    const { actions } = longChat(1);
    let views = 0;
    const { host, store } = renderStore({ ...actions, view: () => (views++, actions.view()) });
    await waitFor(() => expect(store.state.view?.scan?.items.length).toBeGreaterThan(0));
    const first = store.state.view!.scan!.items[0];
    host.send({ type: "changed", files: ["keep.json"] });
    await waitFor(() => expect(views).toBe(2));
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(store.state.view!.scan!.items[0]).toBe(first);
  });
});
