import { fireEvent, waitFor, within } from "@testing-library/dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatResponse } from "./api.gen";
import { GIB, home, items, scanOf, viewOf } from "./fixtures";
import { memoryLine, memoryTiles, memoryView, pressureRuns, stopLabel } from "./Memory";
import type { MemoryGroup, MemoryResponse, MemoryStopping } from "./memoryTypes";
import { SUGGESTED } from "./Chat";
import { TAB_KEY } from "./store";
import { renderWithFakeHost } from "./test/host";
import appCss from "./app.css?raw";

const AT = 1798050000;

function group(id: string, label: string, footprint: number, is: MemoryGroup["verdict"]["is"], extra: Partial<MemoryGroup> = {}): MemoryGroup {
  return { id, kind: "build", label, where: "~/repos/app", footprint, cpu_percent: 0, idle_seconds: 7200, processes: [], verdict: { is, reasons: [] }, how: "stop", ...extra };
}

const cargo = group("build:41234:1798040000", "cargo test", 6.5e9, "check_first", { cpu_percent: 180, idle_seconds: 0, verdict: { is: "check_first", reasons: ["using CPU now"] } });
const vite = group("server:5100:1798000000", "vite", 1.2 * GIB, "can_be_stopped", { kind: "server", verdict: { is: "can_be_stopped", reasons: ["idle more than 1 h"] } });
const devin = group("app:900:1797990000", "Devin", 4.5 * GIB, "check_first", { kind: "app", where: null, how: "quit", idle_seconds: 30, verdict: { is: "check_first", reasons: ["an app"] } });
const kernel = group("system:0:0", "macOS", 3 * GIB, "never", { kind: "system", where: null, verdict: { is: "never", reasons: ["the system"] } });

/** The `memory` action's answer: the brief's example, with three more groups and 24 h of samples
 * that went to warning, then critical. */
function memoryOf(extra: Partial<MemoryResponse> = {}): MemoryResponse {
  const pressures = ["normal", "warning", "warning", "normal", "critical", "normal"] as const;
  return {
    format: 1,
    sampled_at: AT,
    pressure: "warning",
    total: 48 * GIB,
    used: 42e9,
    compressed: 3e9,
    swap_used: 9.6e9,
    swap_total: 10 * GIB,
    groups: [cargo, devin, kernel, vite],
    history: pressures.map((pressure, index) => ({
      at: AT - (pressures.length - index) * 3600,
      pressure,
      used: (index === 4 ? 46 : 30) * GIB,
      swap_used: 9e9,
      top: { label: index === 4 ? "cargo test" : "Devin", footprint: index === 4 ? 6.5e9 : 4.5e9 },
    })),
    stopping: null,
    ...extra,
  };
}

/** A fake Trubbish answering `view` with a scan, `memory` with `fake.memory`, keeping each
 * memory-stop's arguments. */
function trubbish(memory: MemoryResponse) {
  const fake = { memory, stopped: [] as string[][], chat: { format: 1, chat_id: null, ai: null, model: null, effort: null, next: { ai: "devin" }, chat: null } as ChatResponse };
  const actions = {
    view: () => viewOf(scanOf([home], { items })),
    "scan-progress": () => ({ format: 1, progress: null }),
    "clean-progress": () => ({ cleaning: null }),
    held: () => ({ available: false, entries: [] }),
    "chat-read": () => fake.chat,
    "chat-choices": (args: string[]) => ({ ai: args.at(-1), stale: false, families: [] }),
    memory: () => fake.memory,
    "memory-stop": (args: string[]) => (fake.stopped.push(args), "Trubbish is stopping them."),
  };
  return { fake, actions };
}

let kept: Map<string, string>;
beforeEach(() => {
  kept = new Map();
  vi.stubGlobal("localStorage", { getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => kept.set(key, value), removeItem: (key: string) => kept.delete(key) });
  Element.prototype.scrollIntoView = () => undefined;
});
afterEach(() => vi.unstubAllGlobals());

const tabs = (container: HTMLElement) => within(container).getByRole("tablist", { name: "What Trubbish shows" });
const tab = (container: HTMLElement, name: string) => within(tabs(container)).getByRole("tab", { name });

describe("the Memory tab", () => {
  it("starts on Disk, switches to Memory, and opens on the tab chosen last", async () => {
    const { actions } = trubbish(memoryOf());
    const first = renderWithFakeHost({ actions }).container;
    await within(first).findByRole("region", { name: "Disk map" });
    expect(tab(first, "Disk")).toHaveAttribute("aria-selected", "true");
    fireEvent.click(tab(first, "Memory"));
    await within(first).findByRole("region", { name: "Memory map" });
    expect(within(first).queryByRole("region", { name: "Disk map" })).toBeNull();
    expect(kept.get(TAB_KEY)).toBe("memory");
    // The chat is the same on both tabs.
    expect(first.querySelector(".t-chat")).not.toBeNull();

    first.remove();
    const again = renderWithFakeHost({ actions }).container;
    await within(again).findByRole("region", { name: "Memory map" });
    expect(tab(again, "Memory")).toHaveAttribute("aria-selected", "true");
  });

  it("reads pressure, memory, and swap, with a bar colored by pressure and the last 24 h", async () => {
    kept.set(TAB_KEY, "memory");
    const { actions } = trubbish(memoryOf());
    const { container } = renderWithFakeHost({ actions });
    const summary = await within(container).findByRole("region", { name: "Memory" });
    expect(summary).toHaveTextContent("Memory: warning · 39 of 48 GiB used · swap 8.9 of 10 GiB");
    const meter = within(summary).getByRole("meter", { name: "Memory used" });
    expect(meter).toHaveAttribute("aria-valuenow", String(42e9));
    expect(meter.querySelector(".t-bar-used")).toHaveAttribute("data-pressure", "warning");
    expect(container.querySelector(".t-pressure-run[data-pressure=critical]")).not.toBeNull();
    expect(container.querySelector("details.t-more > summary")).toHaveTextContent("All groups (4)");
  });

  it("the chart names the peak's largest group and when pressure was high", () => {
    const view = memoryView(memoryOf().history);
    expect(view.title).toBe("Memory since " + new Date((AT - 6 * 3600) * 1000).toLocaleTimeString(undefined, { timeStyle: "short" }));
    expect(view.summary).toMatch(/^Peak 46 GiB at .*, most in cargo test \(6\.1 GiB\)\. Warning .*–.*; critical .*\.$/);
    expect(view.data.lines.map((line) => line.id)).toEqual(["used", "swap"]);
    expect(pressureRuns(memoryOf().history).map((run) => [run.pressure, run.to - run.from])).toEqual([
      ["warning", 3600],
      ["critical", 0],
    ]);
    expect(memoryLine(memoryOf({ swap_total: 0 }))).toBe("Memory: warning · 39 of 48 GiB used");
  });

  it("colors each group's tile by its verdict, the smallest beyond 20 in Everything else", async () => {
    kept.set(TAB_KEY, "memory");
    const { actions } = trubbish(memoryOf());
    const { container } = renderWithFakeHost({ actions });
    const map = await within(container).findByRole("group", { name: /^Memory map/ });
    const tile = (name: string) => within(map).getByRole("button", { name: new RegExp(`^${name},`) });
    expect(tile("vite")).toHaveAttribute("data-tone", "danger");
    expect(tile("cargo test")).toHaveAttribute("data-tone", "warning");
    expect(tile("cargo test")).toHaveAccessibleName("cargo test, 6.1 GiB, Check first · ~/repos/app");
    expect(tile("macOS")).toHaveAttribute("data-tone", "neutral");

    const many = Array.from({ length: 23 }, (_, index) => group(`g${index}`, `g${index}`, (index + 1) * GIB, "can_be_stopped"));
    const tiles = memoryTiles(many, null, []);
    expect(tiles).toHaveLength(21);
    expect(tiles.at(-1)).toEqual({ id: "everything-else", label: "Everything else", value: 6 * GIB });
  });

  it("a stop stripes the group it's on, shows one it just stopped green, then leaves it out", () => {
    const stopping = (state: "working" | "stopped"): MemoryStopping => ({ started_at: "2026-12-23T09:58:00Z", finished_at: null, by_agent: false, problem: null, items: [{ id: vite.id, name: "vite", footprint: vite.footprint, how: "stop", state, says: null }] });
    expect(memoryTiles([vite, cargo], stopping("working"), []).find((tile) => tile.id === vite.id)?.busy).toBe("Stopping…");
    expect(memoryTiles([vite, cargo], stopping("stopped"), [vite.id]).find((tile) => tile.id === vite.id)).toMatchObject({ tone: "success", detail: "stopped, freed 1.2 GiB" });
    expect(memoryTiles([vite, cargo], stopping("stopped"), []).map((tile) => tile.id)).toEqual([cargo.id]);
  });

  it("keeps the pressure band's runs and a stop's lines as memory is read again", async () => {
    kept.set(TAB_KEY, "memory");
    const stopping: MemoryStopping = {
      started_at: "2026-12-23T09:58:00Z",
      finished_at: "2026-12-23T09:58:05Z",
      by_agent: false,
      problem: null,
      items: [
        { id: vite.id, name: "vite", footprint: vite.footprint, how: "stop", state: "stopped", says: null },
        { id: cargo.id, name: "cargo test", footprint: cargo.footprint, how: "stop", state: "skipped", says: "it changed" },
      ],
    };
    const { fake, actions } = trubbish(memoryOf({ stopping }));
    const { container } = renderWithFakeHost({ actions });
    const lines = () => within(within(container).getByRole("list", { name: "Stopped" })).getAllByRole("listitem");
    await within(container).findByRole("list", { name: "Stopped" });
    const runs = [...container.querySelectorAll(".t-pressure-run")];
    const before = lines();
    expect(runs).toHaveLength(2);
    expect(before).toHaveLength(2);
    fake.memory = memoryOf({ stopping, used: 43e9 });
    document.dispatchEvent(new Event("visibilitychange"));
    await within(container).findByText(/40 of 48 GiB used/);
    expect([...container.querySelectorAll(".t-pressure-run")]).toEqual(runs);
    expect(lines()[0]).toBe(before[0]);
    expect(lines()[1]).toBe(before[1]);
  });

  it("Stop sends the groups checked in All groups to memory-stop, for Prompting Time to confirm", async () => {
    kept.set(TAB_KEY, "memory");
    const { fake, actions } = trubbish(memoryOf());
    const { container } = renderWithFakeHost({ actions });
    const details = (await within(container).findByText("All groups (4)")).closest("details")!;
    details.open = true;
    fireEvent(details, new Event("toggle"));
    const list = await within(container).findByRole("region", { name: "Groups" });
    // macOS is never stopped, so it has no checkbox.
    expect(within(list).queryByRole("checkbox", { name: "macOS" })).toBeNull();
    fireEvent.click(within(list).getByRole("checkbox", { name: "vite in ~/repos/app" }));
    await within(list).findByRole("button", { name: "Stop vite" });
    fireEvent.click(within(list).getByRole("checkbox", { name: "Devin" }));
    const stop = await within(list).findByRole("button", { name: "Stop or quit 2 groups" });
    fireEvent.click(stop);
    await waitFor(() => expect(fake.stopped).toEqual([[devin.id, vite.id]]));
    expect(stopLabel([devin])).toBe("Quit Devin");
    expect(stopLabel([vite, cargo])).toBe("Stop 2 groups");
  });

  it("the agent's memory card stops exactly the groups it names that can still be stopped", async () => {
    const { fake, actions } = trubbish(memoryOf());
    fake.chat = {
      format: 1,
      chat_id: "0123456789abcdef0123456789abcdef",
      ai: "devin",
      model: null,
      effort: null,
      context_budget: null,
      next: { ai: "devin" },
      level: "auto",
      chat: {
        format: 1,
        id: "0123456789abcdef0123456789abcdef",
        status: "idle",
        items: [{ kind: "proposal", id: "p1", title: "Free 7.2 GiB of memory", body: "Leftovers.", target: `memory:${JSON.stringify([vite.id, cargo.id, kernel.id, "build:1:1"])}` }],
        queue: [],
        queue_held: false,
        context: null,
      },
    };
    const { container } = renderWithFakeHost({ actions });
    const card = await within(container).findByRole("region", { name: "Free 7.2 GiB of memory" });
    await waitFor(() => expect(card.querySelectorAll(".t-proposal-items li")).toHaveLength(2));
    expect(card).toHaveTextContent("2 no longer running or not stoppable");
    fireEvent.click(within(card).getByRole("button", { name: "Stop these" }));
    await waitFor(() => expect(fake.stopped).toEqual([[vite.id, cargo.id]]));
    expect(SUGGESTED).toContain("What's using memory?");
  });

  it("the agent's memory card names a group by a process in it, such as one holding a folder", async () => {
    const script = group("other:25854:1798040000", "sh", 2e6, "can_be_stopped", { kind: "other", processes: [{ pid: 25854, name: "sh", footprint: 2e6, cpu_percent: 0 }, { pid: 25900, name: "sleep", footprint: 1e5, cpu_percent: 0 }] });
    const { fake, actions } = trubbish(memoryOf({ groups: [cargo, devin, kernel, vite, script] }));
    fake.chat = {
      format: 1,
      chat_id: "0123456789abcdef0123456789abcdef",
      ai: "devin",
      model: null,
      effort: null,
      context_budget: null,
      next: { ai: "devin" },
      level: "auto",
      chat: {
        format: 1,
        id: "0123456789abcdef0123456789abcdef",
        status: "idle",
        items: [{ kind: "proposal", id: "p1", title: "Stop what holds the target", body: "A script.", target: `memory:${JSON.stringify(["pid:25854", "pid:25900", "pid:7", cargo.id])}` }],
        queue: [],
        queue_held: false,
        context: null,
      },
    };
    const { container } = renderWithFakeHost({ actions });
    const card = await within(container).findByRole("region", { name: "Stop what holds the target" });
    await waitFor(() => expect(card.querySelectorAll(".t-proposal-items li")).toHaveLength(2));
    expect(card).toHaveTextContent("sh in ~/repos/app");
    expect(card).toHaveTextContent("1 no longer running or not stoppable");
    fireEvent.click(within(card).getByRole("button", { name: "Stop these" }));
    await waitFor(() => expect(fake.stopped).toEqual([[script.id, cargo.id]]));
  });

  it("puts a dot on the Memory tab while pressure is a warning or critical", async () => {
    const { fake, actions } = trubbish(memoryOf({ pressure: "normal" }));
    const { host, container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Disk map" });
    const root = tabs(container).parentElement!;
    await waitFor(() => expect(root).not.toHaveClass("t-tabs-warn"));
    fake.memory = memoryOf({ pressure: "critical" });
    host.send({ type: "changed", files: null });
    await waitFor(() => expect(root).toHaveClass("t-tabs-warn"));
    expect(appCss).toMatch(/\.t-tabs-warn > \.pt-tablist > \.pt-tab:last-child::after \{[^}]*content: "" \/ ", memory pressure high";/);
  });
});
