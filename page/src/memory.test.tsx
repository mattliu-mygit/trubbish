import { fireEvent, waitFor, within } from "@testing-library/dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatResponse } from "./api.gen";
import { AT, cargo, devin, GIB, home, items, kernel, memoryGroup as group, memoryOf, scanOf, viewOf, vite, watcher } from "./fixtures";
import { busyGroup, cpuPath, cpuView, memoryLine, memoryTiles, memoryView, pressureRuns, stopLabel } from "./Memory";
import type { MemoryResponse, MemoryStopping } from "./memoryTypes";
import { SUGGESTED } from "./Chat";
import { CallError } from "solid-ditto/plugin-page";
import { MEMORY_POLL_MS, TAB_KEY } from "./store";
import { renderWithFakeHost } from "./test/host";
import appCss from "./app.css?raw";

/** A fake Trubbish answering `view` with a scan, `memory` with `fake.memory`, keeping each
 * memory-stop's and chat-send's arguments. */
function trubbish(memory: MemoryResponse) {
  const fake = { memory, stopped: [] as string[][], sent: [] as string[][], chat: { format: 1, chat_id: null, ai: null, model: null, effort: null, next: { ai: "devin" }, chat: null } as ChatResponse };
  const actions = {
    view: () => viewOf(scanOf([home], { items })),
    "scan-progress": () => ({ format: 1, progress: null }),
    "clean-progress": () => ({ cleaning: null }),
    held: () => ({ available: false, entries: [] }),
    "chat-read": () => fake.chat,
    "chat-choices": (args: string[]) => ({ ai: args.at(-1), stale: false, families: [] }),
    memory: () => fake.memory,
    "memory-stop": (args: string[]) => (fake.stopped.push(args), "Trubbish is stopping them."),
    "chat-send": (args: string[]) => (fake.sent.push(args), fake.chat),
  };
  return { fake, actions };
}

beforeEach(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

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
    expect(localStorage.getItem(TAB_KEY)).toBe("memory");
    // Its headings start at the page's h1, as the Disk tab's do.
    expect(within(first).getByRole("heading", { level: 1, name: "Trubbish" })).toBeInTheDocument();
    // The chat is the same on both tabs.
    expect(first.querySelector(".t-chat")).not.toBeNull();

    first.remove();
    const again = renderWithFakeHost({ actions }).container;
    await within(again).findByRole("region", { name: "Memory map" });
    expect(tab(again, "Memory")).toHaveAttribute("aria-selected", "true");
  });

  it("reads pressure, memory, and swap, with a bar colored by pressure and the last 24 h", async () => {
    localStorage.setItem(TAB_KEY, "memory");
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
    expect(view.title).toBe("Memory since " + new Date((AT - 5 * 3600) * 1000).toLocaleTimeString(undefined, { timeStyle: "short" }));
    expect(view.summary).toMatch(/^Peak 46 GiB at .*, most in cargo test \(6\.1 GiB\)\. Warning .*–.*; critical .*\.$/);
    // Memory used and swap, in GiB, as before the CPU had a chart of its own.
    expect(view.metric).toMatchObject({ unit: "GiB", min: 0 });
    expect(view.data.lines.map((line) => line.id)).toEqual(["used", "swap"]);
    expect(pressureRuns(memoryOf().history).map((run) => [run.pressure, run.to - run.from])).toEqual([
      ["warning", 3600],
      ["critical", 0],
    ]);
    expect(memoryLine(memoryOf({ swap_total: 0 }))).toBe("Memory: warning · 39 of 48 GiB used");
  });

  it("colors each group's tile by its verdict, the smallest beyond 20 in Everything else", async () => {
    localStorage.setItem(TAB_KEY, "memory");
    const { actions } = trubbish(memoryOf());
    const { container } = renderWithFakeHost({ actions });
    const map = await within(container).findByRole("group", { name: /^Memory map/ });
    const tile = (name: string) => within(map).getByRole("button", { name: new RegExp(`^${name} `) });
    expect(tile("vite")).toHaveAttribute("data-tone", "danger");
    expect(tile("cargo test")).toHaveAttribute("data-tone", "warning");
    expect(tile("cargo test")).toHaveAccessibleName("cargo test 6.1 GiB · Check first · ~/repos/app");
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
    localStorage.setItem(TAB_KEY, "memory");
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
    localStorage.setItem(TAB_KEY, "memory");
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

  it("while a confirmed stop runs, it reads memory every second, not every 10", async () => {
    localStorage.setItem(TAB_KEY, "memory");
    const { actions } = trubbish(memoryOf());
    let reads = 0;
    let finish = () => {};
    const counted = { ...actions, memory: () => (reads++, actions.memory()), "memory-stop": () => new Promise<string>((done) => (finish = () => done("Stopped."))) };
    const { container } = renderWithFakeHost({ actions: counted });
    const details = (await within(container).findByText("All groups (4)")).closest("details")!;
    details.open = true;
    fireEvent(details, new Event("toggle"));
    const list = await within(container).findByRole("region", { name: "Groups" });
    fireEvent.click(within(list).getByRole("checkbox", { name: "vite in ~/repos/app" }));
    const before = reads;
    fireEvent.click(await within(list).findByRole("button", { name: "Stop vite" }));
    // The stop's call waits for the stop; reads go on meanwhile at the stopping pace.
    await waitFor(() => expect(reads).toBeGreaterThanOrEqual(before + 3), { timeout: 3500 });
    finish();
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
        first_seq: 0,
        has_older: false,
        has_newer: false,
        total: 1,
      },
    };
    const { container } = renderWithFakeHost({ actions });
    const card = await within(container).findByRole("region", { name: "Free 7.2 GiB of memory" });
    expect(within(card).getByRole("heading", { level: 3, name: "Free 7.2 GiB of memory" })).toBeInTheDocument();
    await waitFor(() => expect(card.querySelectorAll(".t-proposal-items li")).toHaveLength(2));
    expect(card).toHaveTextContent("2 no longer running or not stoppable");
    fireEvent.click(within(card).getByRole("button", { name: "Stop these" }));
    await waitFor(() => expect(fake.stopped).toEqual([[vite.id, cargo.id]]));
    expect(SUGGESTED).toContain("What's using memory?");
    // The CPU's question sits beside memory's.
    expect(SUGGESTED.slice(SUGGESTED.indexOf("What's using memory?"))).toEqual(["What's using memory?", "Why is my Mac slow?"]);
    expect(container.querySelector(".t-chat textarea")).toHaveAttribute("placeholder", "Ask about your disk, memory, or CPU…");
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
        first_seq: 0,
        has_older: false,
        has_newer: false,
        total: 1,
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

  it("shows the Mac's CPU under memory", async () => {
    localStorage.setItem(TAB_KEY, "memory");
    const { actions } = trubbish(memoryOf());
    const { container } = renderWithFakeHost({ actions });
    const summary = await within(container).findByRole("region", { name: "Memory" });
    expect(summary).toHaveTextContent("CPU 31% of 12 cores");
    const meter = within(summary).getByRole("meter", { name: "CPU used" });
    expect(meter).toHaveAttribute("aria-valuenow", "31");
    expect(meter).toHaveAttribute("aria-valuemax", "100");
  });

  it("shows CPU – before the sampler knows it", async () => {
    localStorage.setItem(TAB_KEY, "memory");
    const { fake, actions } = trubbish(memoryOf({ cpu_percent: 0, cpu_known: false }));
    const { container } = renderWithFakeHost({ actions });
    const summary = await within(container).findByRole("region", { name: "Memory" });
    expect(summary).toHaveTextContent("CPU – of 12 cores");
    expect(summary).not.toHaveTextContent("CPU 0%");
    expect(within(summary).queryByRole("meter", { name: "CPU used" })).toBeNull();
    // Where the counters can't be read, the cores aren't known either.
    fake.memory = memoryOf({ cpu_percent: 0, cpu_known: false, cores: 0 });
    document.dispatchEvent(new Event("visibilitychange"));
    await waitFor(() => expect(summary.querySelector(".t-cpu-line")).toHaveTextContent(/^CPU –$/));
  });

  it("a second chart draws the CPU, 0–100%, a gap where it wasn't known, and the busy stretch under it", async () => {
    // Known, known, unknown (as after sleep), known, known, known.
    const history = memoryOf().history.map((line, index) => ({ ...line, cpu_percent: index === 2 ? null : line.cpu_percent }));
    const view = cpuView(history);
    const clock = (at: number) => new Date(at * 1000).toLocaleTimeString(undefined, { timeStyle: "short" });
    expect(view.title).toBe(`CPU since ${clock(AT - 5 * 3600)}`);
    expect(view.summary).toBe(`Peaked at 31% at ${clock(AT)}.`);
    // Two lines: the two samples before the gap, the three after; none drawn at 0%.
    const path = cpuPath(history, 1000, 100);
    expect(path.match(/M/g)).toHaveLength(2);
    expect(path).toBe("M0.0,88.0L200.0,88.0M600.0,88.0L800.0,88.0L1000.0,69.0");
    expect(cpuView(memoryOf().history.map((line) => ({ ...line, cpu_percent: null }))).summary).toBe("Not measured yet.");

    localStorage.setItem(TAB_KEY, "memory");
    const { actions } = trubbish(memoryOf({ groups: [cargo, devin, kernel, vite, watcher], history }));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Memory map" });
    const chart = within(container).getByRole("img", { name: `CPU since ${clock(AT - 5 * 3600)}. Peaked at 31% at ${clock(AT)}.` });
    expect(chart.querySelectorAll("path.t-cpu-line")).toHaveLength(2);
    // It sits under the memory chart, whose pressure band stays under it.
    const memoryChart = container.querySelector(".t-memory-chart")!;
    expect(memoryChart).toHaveTextContent(`Memory since ${clock(AT - 5 * 3600)}`);
    expect(memoryChart.querySelector(".t-pressure-run")).not.toBeNull();
    expect(memoryChart.compareDocumentPosition(chart) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // The busy strip is under the CPU chart. The history spans 5 h up to the sample; the
    // watcher's 42 min are its last 14%.
    const run = container.querySelector<HTMLElement>(".t-cpu-chart .t-busy-run")!;
    expect(run).not.toBeNull();
    expect(run.style.insetInlineStart).toBe(`${(100 * (5 * 3600 - 42 * 60)) / (5 * 3600)}%`);
    expect(run.title).toMatch(/^node watch\.js, 100% CPU since /);
    // No busy group, no busy band.
    const calm = renderWithFakeHost({ actions: trubbish(memoryOf({ pressure: "normal", history: memoryOf().history.map((line) => ({ ...line, pressure: "normal" as const })) })).actions }).container;
    await within(calm).findByRole("region", { name: "Memory map" });
    expect(calm.querySelector(".t-busy-run")).toBeNull();
    expect(calm.querySelector(".t-cpu-chart")).not.toBeNull();
  });

  it("names the group busy longest, ties to the higher CPU, as status's warning does", () => {
    const busy = (id: string, cpu_percent: number, busy_seconds: number, is: "can_be_stopped" | "check_first" | "never" = "check_first") => group(id, id, GIB, is, { cpu_percent, busy_seconds, idle_seconds: 0 });
    const build = busy("cargo build", 400, 20 * 60);
    const watch = busy("node watch.js", 90, 42 * 60, "can_be_stopped");
    expect(busyGroup([build, watch])?.id).toBe("node watch.js");
    const serve = busy("node serve.js", 100, 42 * 60);
    expect(busyGroup([build, watch, serve])?.id).toBe("node serve.js");
    // Never named, however long; under 15 minutes, not yet.
    expect(busyGroup([busy("kernel_task", 300, 3 * 3600, "never"), busy("vite", 100, 15 * 60 - 10)])).toBeUndefined();
  });

  it("sorts the groups by CPU", async () => {
    localStorage.setItem(TAB_KEY, "memory");
    const busyKernel = { ...kernel, cpu_percent: 40 };
    const { fake, actions } = trubbish(memoryOf({ groups: [cargo, devin, busyKernel, vite, watcher] }));
    const { container } = renderWithFakeHost({ actions });
    const details = (await within(container).findByText("All groups (5)")).closest("details")!;
    details.open = true;
    fireEvent(details, new Event("toggle"));
    const list = await within(container).findByRole("region", { name: "Groups" });
    const offeredRows = () => [...within(list).getByRole("list", { name: "Groups to stop" }).querySelectorAll(".pt-selectable-row")].map((row) => row.querySelector(".pt-list-row-title")?.textContent);
    const sort = within(list).getByRole("group", { name: "Sort by" });
    expect(within(sort).getByRole("button", { name: "Memory" })).toHaveAttribute("aria-pressed", "true");
    expect(offeredRows()).toEqual(["cargo test", "Devin", "vite", "node watch.js"]);

    fireEvent.click(within(sort).getByRole("button", { name: "CPU" }));
    await waitFor(() => expect(offeredRows()).toEqual(["cargo test", "node watch.js", "Devin", "vite"]));
    expect(within(sort).getByRole("button", { name: "CPU" })).toHaveAttribute("aria-pressed", "true");

    // A re-read keeps the sort: the watcher now uses the most CPU.
    fake.memory = memoryOf({ groups: [{ ...cargo, cpu_percent: 20 }, devin, busyKernel, vite, { ...watcher, cpu_percent: 150 }] });
    document.dispatchEvent(new Event("visibilitychange"));
    await waitFor(() => expect(offeredRows()).toEqual(["node watch.js", "cargo test", "Devin", "vite"]));
    expect(within(within(list).getByRole("group", { name: "Sort by" })).getByRole("button", { name: "CPU" })).toHaveAttribute("aria-pressed", "true");
  });

  it("a busy group's row says how long and is marked", async () => {
    localStorage.setItem(TAB_KEY, "memory");
    const { actions } = trubbish(memoryOf({ groups: [cargo, devin, kernel, vite, watcher] }));
    const { container } = renderWithFakeHost({ actions });
    const details = (await within(container).findByText("All groups (5)")).closest("details")!;
    details.open = true;
    fireEvent(details, new Event("toggle"));
    const list = await within(container).findByRole("region", { name: "Groups" });
    const row = [...list.querySelectorAll<HTMLElement>(".pt-list-row")].find((row) => row.textContent?.includes("node watch.js"))!;
    expect(row).toHaveAttribute("data-busy");
    expect(row).toHaveTextContent("100% CPU for 42 min");
    expect(row).not.toHaveTextContent("active now");
    const calm = [...list.querySelectorAll<HTMLElement>(".pt-list-row")].find((row) => row.textContent?.includes("cargo test"))!;
    expect(calm).not.toHaveAttribute("data-busy");
    expect(calm).toHaveTextContent("180% CPU");
  });

  it("a notice names a group busy 15 minutes, Show selects its row, Ask the agent sends a message", async () => {
    localStorage.setItem(TAB_KEY, "memory");
    const { fake, actions } = trubbish(memoryOf({ groups: [cargo, devin, kernel, vite, watcher] }));
    const { container } = renderWithFakeHost({ actions });
    const notice = await within(container).findByRole("region", { name: "Busy" });
    expect(notice).toHaveTextContent("Busy for 42 min: node watch.js in ~/repos/app-old, 100% CPU, its folder was deleted; its terminal closed.");
    // It sits above the readout.
    expect(notice.compareDocumentPosition(within(container).getByRole("region", { name: "Memory" })) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    fireEvent.click(within(notice).getByRole("button", { name: "Show" }));
    const details = (await within(container).findByText("All groups (5)")).closest("details")!;
    await waitFor(() => expect(details.open).toBe(true));
    await waitFor(() => expect(container.querySelector(`[data-key="${watcher.id}"]`)).toHaveAttribute("aria-current", "true"));

    fireEvent.click(within(notice).getByRole("button", { name: "Ask the agent" }));
    await waitFor(() => expect(fake.sent).toHaveLength(1));
    expect(fake.sent[0].at(-1)).toBe("Why is node watch.js in ~/repos/app-old using a full core, and should it stop?");
  });

  it("in a narrow pane, Ask the agent opens the Ask tab, where its chat shows", async () => {
    Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get: () => 420 });
    try {
      localStorage.setItem(TAB_KEY, "memory");
      const { fake, actions } = trubbish(memoryOf({ groups: [cargo, devin, kernel, vite, watcher] }));
      const { container } = renderWithFakeHost({ actions });
      const notice = await within(container).findByRole("region", { name: "Busy" });
      fireEvent.click(within(notice).getByRole("button", { name: "Ask the agent" }));
      await waitFor(() => expect(fake.sent).toHaveLength(1));
      await waitFor(() => expect(tab(container, "Ask")).toHaveAttribute("aria-selected", "true"));
      expect(container.querySelector(".t-chat")?.closest(".sc-split-pane")).not.toHaveAttribute("hidden");
    } finally {
      delete (HTMLElement.prototype as { clientWidth?: number }).clientWidth;
    }
  });

  it("reads memory every 10 seconds only while the page shows, and again as soon as it shows", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    let visibility: DocumentVisibilityState = "visible";
    const visible = vi.spyOn(document, "visibilityState", "get").mockImplementation(() => visibility);
    try {
      const { actions } = trubbish(memoryOf());
      let reads = 0;
      renderWithFakeHost({ actions: { ...actions, memory: () => (reads++, actions.memory()) } });
      await vi.waitFor(() => expect(reads).toBe(1));
      await vi.advanceTimersByTimeAsync(MEMORY_POLL_MS);
      expect(reads).toBe(2);
      // Hidden, as when Prompting Time's window is: no reads, however long.
      visibility = "hidden";
      await vi.advanceTimersByTimeAsync(MEMORY_POLL_MS * 6);
      expect(reads).toBe(2);
      visibility = "visible";
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.waitFor(() => expect(reads).toBe(3));
    } finally {
      visible.mockRestore();
      vi.useRealTimers();
    }
  });

  it("after New chat, Ask the agent starts a chat and the panel shows it", async () => {
    localStorage.setItem(TAB_KEY, "memory");
    const { fake, actions } = trubbish(memoryOf({ groups: [cargo, devin, kernel, vite, watcher] }));
    const said = (id: string, text: string): ChatResponse => ({
      format: 1,
      chat_id: id,
      ai: "devin",
      model: null,
      effort: null,
      context_budget: null,
      next: { ai: "devin" },
      level: "auto",
      chat: { format: 1, id, status: "idle", items: [{ kind: "user", id: "u1", text, at: 1 }], queue: [], queue_held: false, context: null, first_seq: 0, has_older: false, has_newer: false, total: 1 },
    });
    fake.chat = said("a".repeat(32), "Is the pnpm store safe to delete?");
    const { container } = renderWithFakeHost({ actions: { ...actions, "chat-send": (args: string[]) => (fake.sent.push(args), (fake.chat = said("b".repeat(32), args.at(-1)!))) } });
    const chat = container.querySelector(".t-chat") as HTMLElement;
    await within(chat).findByText("Is the pnpm store safe to delete?");
    fireEvent.click(within(chat).getByRole("button", { name: "New chat" }));
    await waitFor(() => expect(within(chat).queryByText("Is the pnpm store safe to delete?")).toBeNull());

    const notice = await within(container).findByRole("region", { name: "Busy" });
    fireEvent.click(within(notice).getByRole("button", { name: "Ask the agent" }));
    await waitFor(() => expect(fake.sent).toEqual([["--new", "--ai=devin", "Why is node watch.js in ~/repos/app-old using a full core, and should it stop?"]]));
    await within(chat).findByText("Why is node watch.js in ~/repos/app-old using a full core, and should it stop?");
  });

  it("a memory reading Trubbish can't read says why, and the next change to memory's files reads it again", async () => {
    localStorage.setItem(TAB_KEY, "memory");
    const { actions } = trubbish(memoryOf());
    let fails = true;
    const why = "/state/memory/now.json isn't Trubbish's memory reading: missing field `cpu_percent`";
    const { host, container } = renderWithFakeHost({
      actions: {
        ...actions,
        memory: () => {
          if (fails) throw new CallError(why, { stage: "run", exit_code: 1, stderr: why });
          return actions.memory();
        },
      },
    });
    expect((await within(container).findByRole("alert")).textContent).toContain("missing field `cpu_percent`");
    expect(within(container).getByRole("button", { name: "Try again" })).toBeInTheDocument();
    // The sampler rewrites now.json within 10 s.
    fails = false;
    host.send({ type: "changed", files: ["memory/now.json"] });
    await within(container).findByRole("region", { name: "Memory map" });
    expect(within(container).queryByRole("alert")).toBeNull();
  });

  it("no notice for a group rated Never or under 15 minutes", async () => {
    localStorage.setItem(TAB_KEY, "memory");
    const busyKernel = { ...kernel, cpu_percent: 300, idle_seconds: 0, busy_seconds: 3600 };
    const fresh = { ...watcher, busy_seconds: 15 * 60 - 10 };
    const { actions } = trubbish(memoryOf({ pressure: "normal", groups: [cargo, devin, busyKernel, vite, fresh] }));
    const { container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Memory map" });
    expect(within(container).queryByRole("region", { name: "Busy" })).toBeNull();
    expect(container.querySelector(".t-busy-run")).toBeNull();
    expect(tabs(container).parentElement).not.toHaveClass("t-tabs-busy");
    // The system's row still says it's busy; the watcher's doesn't yet.
    const details = (await within(container).findByText("All groups (5)")).closest("details")!;
    details.open = true;
    fireEvent(details, new Event("toggle"));
    const never = await within(container).findByRole("region", { name: "Never stopped" });
    expect(never.querySelector(".pt-list-row")).toHaveAttribute("data-busy");
    expect(never).toHaveTextContent("300% CPU for 1 h");
    const row = [...container.querySelectorAll<HTMLElement>(".pt-list-row")].find((row) => row.textContent?.includes("node watch.js"))!;
    expect(row).not.toHaveAttribute("data-busy");
  });

  it("the Memory tab gets its dot for a busy group", async () => {
    const { fake, actions } = trubbish(memoryOf({ pressure: "normal" }));
    const { host, container } = renderWithFakeHost({ actions });
    await within(container).findByRole("region", { name: "Disk map" });
    const root = tabs(container).parentElement!;
    await waitFor(() => expect(root).not.toHaveClass("t-tabs-busy"));
    fake.memory = memoryOf({ pressure: "normal", groups: [cargo, devin, kernel, vite, watcher] });
    host.send({ type: "changed", files: null });
    await waitFor(() => expect(root).toHaveClass("t-tabs-busy"));
    expect(root).not.toHaveClass("t-tabs-warn");
    expect(appCss).toMatch(/\.t-tabs-busy > \.pt-tablist > \.pt-tab:nth-child\(2\)::after \{[^}]*content: "" \/ ", a group is busy";/);
    // Pressure comes first: its dot and words replace the busy one's.
    fake.memory = memoryOf({ pressure: "critical", groups: [cargo, devin, kernel, vite, watcher] });
    host.send({ type: "changed", files: null });
    await waitFor(() => expect(root).toHaveClass("t-tabs-warn"));
    expect(root).not.toHaveClass("t-tabs-busy");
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
    expect(appCss).toMatch(/\.t-tabs-warn > \.pt-tablist > \.pt-tab:nth-child\(2\)::after \{[^}]*content: "" \/ ", memory pressure high";/);
  });
});
