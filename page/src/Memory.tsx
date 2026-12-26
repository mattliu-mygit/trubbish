import { For, Show } from "solid-js";
import { Button, ListRow, SelectableList } from "solid-ditto";
import { Treemap, ViewBlock, type SeriesView, type TreemapTile } from "solid-ditto/viz";
import { size } from "./format";
import { middleTruncate } from "./paths";
import type { MemoryGroup, MemoryHistoryLine, MemoryPressure, MemoryResponse, MemoryStopping, MemoryStoppingGroup, MemoryVerdict } from "./memoryTypes";
import { MAX_CLEAN, type MemorySort, type PageStore, stoppedIds, stopRuns } from "./store";

const GIB = 2 ** 30;

/** The most groups the memory map draws; the rest join Everything else. */
export const MAX_GROUP_TILES = 20;

/** How long a group holds a full core before the tab's dot and the notice name it, in seconds;
 * keep it the same as the busy warning of status.rs's memory item. */
export const BUSY_NOTICE_SECONDS = 15 * 60;

const VERDICT: Record<MemoryVerdict["is"], [TreemapTile["tone"], string]> = {
  can_be_stopped: ["danger", "Can be stopped"],
  check_first: ["warning", "Check first"],
  never: ["neutral", "Never stopped"],
};

/** Bytes as whole GiB from 10 GiB on, else to a tenth, without the unit: "39", "8.9". */
const gibNumber = (bytes: number) => {
  const gib = bytes / GIB;
  return gib >= 10 ? String(Math.round(gib)) : gib.toFixed(1);
};

/** Pressure is a warning or critical. */
export const strained = (pressure: MemoryPressure | undefined) => pressure === "warning" || pressure === "critical";

/** The readout's one line, such as "Memory: warning · 39 of 48 GiB used · swap 8.9 of 10 GiB";
 * without swap when the Mac has none. */
export function memoryLine(memory: MemoryResponse): string {
  return [
    `Memory: ${memory.pressure}`,
    `${gibNumber(memory.used)} of ${gibNumber(memory.total)} GiB used`,
    memory.swap_total > 0 && `swap ${gibNumber(memory.swap_used)} of ${gibNumber(memory.swap_total)} GiB`,
  ]
    .filter(Boolean)
    .join(" · ");
}

/** A busy stretch in words: "42 min", "1 h", "2 h 5 min". */
export function busyFor(seconds: number): string {
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  const rest = minutes % 60;
  return `${Math.floor(minutes / 60)} h${rest > 0 ? ` ${rest} min` : ""}`;
}

/** Whether a group has held a full core long enough for its row to say so. */
const busyLong = (group: MemoryGroup) => group.busy_seconds >= BUSY_NOTICE_SECONDS;

/** The group the notice names, by the rule status.rs's busy warning follows too: of those busy
 * `BUSY_NOTICE_SECONDS` or more that aren't rated Never, the one busy longest, ties to the higher
 * CPU; none when no group qualifies. A group rated Never, such as the system's, is never named,
 * though its row still says it's busy. */
export function busyGroup(groups: MemoryGroup[]): MemoryGroup | undefined {
  return groups.filter((group) => busyLong(group) && group.verdict.is !== "never").sort((a, b) => b.busy_seconds - a.busy_seconds || b.cpu_percent - a.cpu_percent)[0];
}

/** The group the notice names now, leaving out those the stop shown stopped. */
export const busyNow = (memory: MemoryResponse | null) => (memory ? busyGroup(memory.groups.filter((group) => !stoppedIds(memory.stopping).includes(group.id))) : undefined);

/** A group's label and where it works: "node watch.js in ~/repos/app-old". */
const named = (group: MemoryGroup) => [group.label, group.where].filter(Boolean).join(" in ");

/** A verdict in words, with why, such as "Check first: using CPU now". */
export function groupVerdict(group: MemoryGroup): string {
  const words = VERDICT[group.verdict.is][1];
  return group.verdict.reasons.length > 0 ? `${words}: ${group.verdict.reasons.join("; ")}` : words;
}

/** How long a group has used no CPU, such as "idle 3 h"; "active now" under a minute. */
export function idleWords(seconds: number): string {
  if (seconds < 60) return "active now";
  if (seconds < 3600) return `idle ${Math.floor(seconds / 60)} min`;
  if (seconds < 2 * 86_400) return `idle ${Math.floor(seconds / 3600)} h`;
  return `idle ${Math.floor(seconds / 86_400)} days`;
}

/** A time in seconds since 1970 as a short local time, such as "9:57 AM". */
const clock = (seconds: number) => new Date(seconds * 1000).toLocaleTimeString(undefined, { timeStyle: "short" });

/** A stretch of samples at one pressure: its level and its first and last sample's time. */
export type PressureRun = { pressure: MemoryPressure; from: number; to: number };

/** The runs of samples under pressure, each its level and its first and last sample's time, oldest
 * first: such as warning 9:23 to 9:35, then critical 9:57 to 9:58. */
export function pressureRuns(history: MemoryHistoryLine[]): PressureRun[] {
  const runs: PressureRun[] = [];
  let previous: MemoryPressure = "normal";
  for (const line of history) {
    if (line.pressure !== "normal") {
      if (line.pressure === previous) runs[runs.length - 1].to = line.at;
      else runs.push({ pressure: line.pressure, from: line.at, to: line.at });
    }
    previous = line.pressure;
  }
  return runs;
}

/** The sample with the most memory used, or null with none. */
export const peakOf = (history: MemoryHistoryLine[]) => history.reduce<MemoryHistoryLine | null>((peak, line) => (peak === null || line.used > peak.used ? line : peak), null);

/**
 * Ditto's series view of memory used and swap used, in GiB, by sample time. Its summary names the
 * peak and the largest group then, and when pressure was a warning or critical, such as "Peak 44
 * GiB at 9:57 AM, most in cargo test (6.1 GiB). Warning 9:23–9:35 AM; critical 9:57–9:58 AM."
 */
export function memoryView(history: MemoryHistoryLine[]): SeriesView {
  const peak = peakOf(history)!;
  const span = history.at(-1)!.at - history[0].at;
  const runs = pressureRuns(history);
  const strain = runs.map((run) => `${run.pressure} ${run.from === run.to ? clock(run.from) : `${clock(run.from)}–${clock(run.to)}`}`).join("; ");
  const summary = [
    `Peak ${gibNumber(peak.used)} GiB at ${clock(peak.at)}${peak.top ? `, most in ${peak.top.label} (${size(peak.top.footprint)})` : ""}.`,
    strain ? `${strain[0].toUpperCase()}${strain.slice(1)}.` : "No memory pressure.",
  ].join(" ");
  const gib = (bytes: number) => Math.round((bytes / GIB) * 10) / 10;
  const iso = (seconds: number) => new Date(seconds * 1000).toISOString();
  return {
    ditto_view: 2,
    kind: "series",
    title: span < 23 * 3600 ? `Memory since ${clock(history[0].at)}` : "Memory, last 24 h",
    summary,
    metric: { label: "used", unit: "GiB", min: 0 },
    data: {
      x: { label: "time", kind: "time" },
      lines: [
        { id: "used", label: "memory used", points: history.map((line) => [iso(line.at), gib(line.used)]) },
        { id: "swap", label: "swap used", points: history.map((line) => [iso(line.at), gib(line.swap_used)]) },
      ],
    },
  };
}

/** Where a stretch of the chart's hours sits on a band under it, clamped to those hours. */
function place(history: MemoryHistoryLine[], from: number, to: number) {
  const first = history[0].at;
  const last = history.at(-1)!.at;
  const span = Math.max(1, last - first);
  const start = Math.max(first, Math.min(from, last));
  const end = Math.max(start, Math.min(to, last));
  return { "inset-inline-start": `${(100 * (start - first)) / span}%`, "inline-size": `max(3px, ${(100 * (end - start)) / span}%)` };
}

/** Under the memory chart, its hours' pressure: each warning or critical stretch marked in its
 * color, which the chart's summary says in words. */
function PressureBand(props: { history: MemoryHistoryLine[] }) {
  return (
    <div class="t-pressure-band" aria-hidden="true">
      <span class="t-quiet">pressure</span>
      <div class="t-pressure-track">
        {/* Keyed by where each run starts: each read of memory makes new runs, and a run goes on
            growing at its end. */}
        <For each={pressureRuns(props.history)} keyed={(run: PressureRun) => `${run.pressure} ${run.from}`}>
          {(run) => <span class="t-pressure-run" data-pressure={run().pressure} title={`${run().pressure} ${clock(run().from)}–${clock(run().to)}`} style={place(props.history, run().from, run().to)} />}
        </For>
      </div>
    </div>
  );
}

/** The CPU chart's title and summary: "CPU since 9:57 AM" or "CPU, last 24 h", and "Peaked at 64% at
 * 9:40 AM.", or "Not measured yet." while no sample knew it. */
export function cpuView(history: MemoryHistoryLine[]): { title: string; summary: string } {
  const span = history.at(-1)!.at - history[0].at;
  const peak = history.reduce<MemoryHistoryLine | null>((top, line) => (line.cpu_percent !== null && (top === null || line.cpu_percent > top.cpu_percent!) ? line : top), null);
  return {
    title: span < 23 * 3600 ? `CPU since ${clock(history[0].at)}` : "CPU, last 24 h",
    summary: peak ? `Peaked at ${Math.round(peak.cpu_percent!)}% at ${clock(peak.at)}.` : "Not measured yet.",
  };
}

/** The CPU chart's line in a `width` by `height` box, 0% at the bottom and 100% at the top: one
 * stretch per run of samples that knew the CPU, so a sample that didn't, such as the first after
 * sleep, leaves a gap rather than a drop to 0%. */
export function cpuPath(history: MemoryHistoryLine[], width: number, height: number): string {
  const first = history[0].at;
  const span = Math.max(1, history.at(-1)!.at - first);
  let path = "";
  let drawing = false;
  for (const line of history) {
    if (line.cpu_percent === null) {
      drawing = false;
      continue;
    }
    const x = (width * (line.at - first)) / span;
    const y = height - (height * Math.min(100, Math.max(0, line.cpu_percent))) / 100;
    path += `${drawing ? "L" : "M"}${x.toFixed(1)},${y.toFixed(1)}`;
    drawing = true;
  }
  return path;
}

/** The SVG box the CPU line is drawn in, stretched to the chart's width. */
const CPU_BOX = { width: 1000, height: 100 };

/** The CPU chart, under the memory chart's hours: the Mac's CPU 0–100%, with gaps where it wasn't
 * known, and under it the busy group's stretch, which the notice above says. */
function CpuChart(props: { history: MemoryHistoryLine[]; busy: MemoryGroup | undefined; sampledAt: number }) {
  const view = () => cpuView(props.history);
  // One path per stretch; a stretch of one sample draws as a dot, its line's round end.
  const stretches = () =>
    cpuPath(props.history, CPU_BOX.width, CPU_BOX.height)
      .split(/(?=M)/)
      .filter(Boolean)
      .map((d) => (d.includes("L") ? d : `${d}h0`));
  return (
    <section class="t-cpu-chart" aria-label="CPU">
      <p class="t-cpu-title">{view().title}</p>
      <p class="t-quiet t-cpu-summary">{view().summary}</p>
      <div class="t-cpu-plot">
        <div class="t-cpu-axis t-quiet" aria-hidden="true">
          <span>100%</span>
          <span>0%</span>
        </div>
        <svg class="t-cpu-svg" viewBox={`0 0 ${CPU_BOX.width} ${CPU_BOX.height}`} preserveAspectRatio="none" role="img" aria-label={`${view().title}. ${view().summary}`}>
          <line class="t-cpu-grid" x1="0" x2={CPU_BOX.width} y1="0" y2="0" vector-effect="non-scaling-stroke" />
          <line class="t-cpu-grid" x1="0" x2={CPU_BOX.width} y1={CPU_BOX.height / 2} y2={CPU_BOX.height / 2} vector-effect="non-scaling-stroke" />
          <line class="t-cpu-grid" x1="0" x2={CPU_BOX.width} y1={CPU_BOX.height} y2={CPU_BOX.height} vector-effect="non-scaling-stroke" />
          <For each={stretches()} keyed={(d: string) => d}>
            {(d) => <path class="t-cpu-line" d={d()} vector-effect="non-scaling-stroke" />}
          </For>
        </svg>
        <Show when={props.busy}>
          {(group) => (
            <>
              <span class="t-quiet t-cpu-busy-label" aria-hidden="true">
                busy
              </span>
              <div class="t-pressure-track" aria-hidden="true">
                <span
                  class="t-busy-run"
                  title={`${group().label}, ${Math.round(group().cpu_percent)}% CPU since ${clock(props.sampledAt - group().busy_seconds)}`}
                  style={place(props.history, props.sampledAt - group().busy_seconds, props.sampledAt)}
                />
              </div>
            </>
          )}
        </Show>
      </div>
    </section>
  );
}

/** The group a stop is on, if any. */
export const stoppingNow = (stopping: MemoryStopping | null): MemoryStoppingGroup | undefined => stopping?.items.find((item) => item.state === "working");

/** What stopping does to a group, as a tile's busy words: "Stopping…" or "Quitting…". */
const busyWords = (item: MemoryStoppingGroup) => (item.how === "quit" ? "Quitting…" : "Stopping…");

/**
 * The memory map's tiles: one per group, by its verdict, its largest `max`, the rest in
 * Everything else. A group the stop shown stopped leaves the map, after showing green with what it
 * freed while in `justStopped`; the group a stop is on is striped.
 */
export function memoryTiles(groups: MemoryGroup[], stopping: MemoryStopping | null, justStopped: readonly string[], max = MAX_GROUP_TILES): TreemapTile[] {
  const stopped = new Set(stoppedIds(stopping).filter((id) => !justStopped.includes(id)));
  const working = stoppingNow(stopping);
  const shown = groups.filter((group) => !stopped.has(group.id)).sort((a, b) => b.footprint - a.footprint);
  const tiles: TreemapTile[] = shown.slice(0, max).map((group) => {
    const [tone, verdict] = VERDICT[group.verdict.is];
    const detail = group.where ? `${verdict} · ${group.where}` : verdict;
    if (justStopped.includes(group.id)) return { id: group.id, label: group.label, value: group.footprint, tone: "success", detail: `${group.how === "quit" ? "quit" : "stopped"}, freed ${size(group.footprint)}` };
    return { id: group.id, label: group.label, value: group.footprint, tone, detail, ...(working?.id === group.id ? { busy: busyWords(working) } : {}) };
  });
  const rest = shown.slice(max).reduce((sum, group) => sum + group.footprint, 0);
  if (rest > 0) tiles.push({ id: "everything-else", label: "Everything else", value: rest });
  return tiles;
}

/** The selection's button: "Stop 2 groups", "Quit Chrome", or "Stop or quit 3 groups" when it
 * holds both apps and other groups. */
export function stopLabel(chosen: MemoryGroup[]): string {
  const quits = chosen.filter((group) => group.how === "quit").length;
  const things = chosen.length === 1 ? chosen[0].label : `${chosen.length} groups`;
  if (quits === 0) return `Stop ${things}`;
  return quits === chosen.length ? `Quit ${things}` : `Stop or quit ${things}`;
}

/** The Mac's CPU in words: "31% of 12 cores"; "– of 12 cores" while not known, as on the sampler's
 * first sample, which has no sample before to measure from; without the cores where they can't be
 * read. */
const cpuWords = (memory: MemoryResponse) =>
  [memory.cpu_known ? `${Math.round(memory.cpu_percent)}%` : "–", memory.cores > 0 && `of ${memory.cores} ${memory.cores === 1 ? "core" : "cores"}`].filter(Boolean).join(" ");

/** Pressure, used memory and swap in one line, with a bar of used memory colored by pressure; then
 * the Mac's CPU and its bar, in the warning's color while a group is busy. */
function MemoryHeader(props: { memory: MemoryResponse; busy: boolean }) {
  const used = () => Math.min(props.memory.used, props.memory.total);
  const cpu = () => Math.min(100, Math.max(0, Math.round(props.memory.cpu_percent)));
  return (
    <div class="t-free">
      <p class="t-free-line">
        <span class="t-memory-line" data-pressure={props.memory.pressure}>
          {memoryLine(props.memory)}
        </span>
      </p>
      <div
        class="t-bar"
        role="meter"
        aria-label="Memory used"
        aria-valuemin={0}
        aria-valuemax={props.memory.total}
        aria-valuenow={used()}
        aria-valuetext={`${size(used())} of ${size(props.memory.total)} used, pressure ${props.memory.pressure}`}
      >
        <div class="t-bar-used" data-pressure={props.memory.pressure} style={{ "inline-size": `${props.memory.total > 0 ? (100 * used()) / props.memory.total : 0}%` }} />
      </div>
      <p class="t-free-line t-cpu-line" title={props.memory.cpu_known ? undefined : "Trubbish measures CPU between two samples in a row; the next sample has it."}>
        <span class="t-memory-line">{`CPU ${cpuWords(props.memory)}`}</span>
      </p>
      <Show when={props.memory.cpu_known}>
        <div class="t-bar" role="meter" aria-label="CPU used" aria-valuemin={0} aria-valuemax={100} aria-valuenow={cpu()} aria-valuetext={cpuWords(props.memory)}>
          <div class="t-bar-used" data-busy={props.busy ? "" : undefined} style={{ "inline-size": `${cpu()}%` }} />
        </div>
      </Show>
      <p class="t-quiet">{`${size(props.memory.compressed)} compressed · sampled ${clock(props.memory.sampled_at)}`}</p>
    </div>
  );
}

/** A stop under way: the group it's on and how far it is; once it ends, each group it stopped with
 * what it freed, and what failed or was skipped and why. */
function StopRow(props: { stopping: MemoryStopping }) {
  const current = () => stoppingNow(props.stopping);
  const ended = () => props.stopping.items.filter((item) => item.state !== "waiting" && item.state !== "working").length;
  const stopped = () => props.stopping.items.filter((item) => item.state === "stopped");
  const freed = () => stopped().reduce((sum, item) => sum + item.footprint, 0);
  const problems = () => props.stopping.items.filter((item) => item.state === "failed" || item.state === "skipped");
  return (
    <div class="t-cleaning">
      <Show when={stopRuns(props.stopping)}>
        <div class="t-now-line">
          <p class="t-now-what">
            <span class="t-now-label">Now</span>
            <Show when={current()} fallback={<span>Starting the next group…</span>}>
              {(item) => (
                <span title={item().name}>
                  {item().how === "quit" ? "quitting" : "stopping"} <span class="t-now-path">{middleTruncate(item().name, 50)}</span>
                </span>
              )}
            </Show>
          </p>
          <p class="t-quiet t-now-counts">
            {[`${props.stopping.by_agent ? "The agent is stopping" : "Stopping"}: ${ended()} of ${props.stopping.items.length} groups`, freed() > 0 && `freed ${size(freed())} so far`].filter(Boolean).join(" · ")}
          </p>
        </div>
      </Show>
      <Show when={!stopRuns(props.stopping)}>
        <p class="t-quiet">{[props.stopping.by_agent ? "Last stopped by the agent" : "Last stopped", freed() > 0 && `freed ${size(freed())}`, props.stopping.problem].filter(Boolean).join(" · ")}</p>
      </Show>
      <ul class="t-done" aria-label="Stopped">
        {/* Keyed by the group: each read of memory makes new items. */}
        <For each={stopped()} keyed={(item: MemoryStoppingGroup) => item.id}>
          {(item) => (
            <li data-went="" title={item().name}>
              <span aria-hidden="true">✓</span> {middleTruncate(item().name, 50)} <span class="t-quiet">{size(item().footprint)}</span>
            </li>
          )}
        </For>
        <For each={problems()} keyed={(item: MemoryStoppingGroup) => item.id}>
          {(item) => (
            <li title={item().says ?? undefined}>
              <span aria-hidden="true">–</span> {middleTruncate(item().name, 50)} <span class="t-quiet">{`${item().state}: ${item().says ?? "no reason given"}`}</span>
            </li>
          )}
        </For>
      </ul>
    </div>
  );
}

/** A group's row: its label, where it works, its memory, CPU, how long it has been idle, and its
 * verdict with why. A group that has held a full core `BUSY_NOTICE_SECONDS` or more says for how
 * long instead of idle, and is marked. */
function GroupRow(props: { group: MemoryGroup }) {
  const cpu = () => `${Math.round(props.group.cpu_percent)}% CPU`;
  return (
    <ListRow
      icon={<span class="t-file" />}
      title={props.group.label}
      data-busy={busyLong(props.group) ? "" : undefined}
      trailing={<span class="t-size">{size(props.group.footprint)}</span>}
      meta={[
        props.group.where,
        busyLong(props.group) ? `${cpu()} for ${busyFor(props.group.busy_seconds)}` : cpu(),
        !busyLong(props.group) && idleWords(props.group.idle_seconds),
        groupVerdict(props.group),
      ]
        .filter(Boolean)
        .join(" · ")}
    />
  );
}

/** `groups` largest first by `sort`: memory held, or CPU used now, then memory held. */
export function sortGroups(groups: MemoryGroup[], sort: MemorySort): MemoryGroup[] {
  return [...groups].sort((a, b) => (sort === "cpu" ? b.cpu_percent - a.cpu_percent : 0) || b.footprint - a.footprint);
}

const SORTS: { value: MemorySort; label: string }[] = [
  { value: "memory", label: "Memory" },
  { value: "cpu", label: "CPU" },
];

/** Memory or CPU, which All groups is sorted by. */
function SortBy(props: { store: PageStore }) {
  return (
    <div class="t-sort" role="group" aria-label="Sort by">
      <span class="t-quiet">Sort by</span>
      <For each={SORTS} keyed={(sort: { value: MemorySort }) => sort.value}>
        {(sort) => (
          <Button aria-pressed={props.store.state.memorySort === sort().value ? "true" : "false"} onClick={() => props.store.sortMemory(sort().value)}>
            {sort().label}
          </Button>
        )}
      </For>
    </div>
  );
}

/** All groups: those that can be stopped or to check first, with checkboxes and one Stop or Quit
 * for the selection, which Prompting Time confirms; then those Trubbish never stops. */
function Groups(props: { store: PageStore; groups: MemoryGroup[] }) {
  const sorted = () => sortGroups(props.groups, props.store.state.memorySort);
  const offered = () => sorted().filter((group) => group.verdict.is !== "never");
  const never = () => sorted().filter((group) => group.verdict.is === "never");
  const chosen = () => offered().filter((group) => props.store.groupsSelected().has(group.id));
  const busy = () => stopRuns(props.store.state.memory?.stopping ?? null) || props.store.state.memoryAction?.state === "running";
  return (
    <section class="t-items" aria-label="Groups">
      <SortBy store={props.store} />
      <Show when={chosen().length > MAX_CLEAN}>
        <p class="t-quiet">Select at most {MAX_CLEAN} groups to stop at once.</p>
      </Show>
      <SelectableList
        label="Groups to stop"
        items={offered()}
        itemId={(group) => group.id}
        rowLabel={named}
        selected={props.store.groupsSelected()}
        onSelectedChange={props.store.setGroupsSelected}
        total={`frees about ${size(chosen().reduce((sum, group) => sum + group.footprint, 0))}`}
        actionLabel={chosen().length > 0 ? stopLabel(chosen()) : "Stop"}
        actionDisabled={busy() || chosen().length > MAX_CLEAN}
        onAction={() => void props.store.stopGroups(chosen().map((group) => group.id))}
        current={props.store.state.memoryCurrent ?? undefined}
        empty="Nothing Trubbish could stop uses memory now."
      >
        {(group) => <GroupRow group={group} />}
      </SelectableList>
      <Show when={never().length > 0}>
        <section class="t-busy" aria-label="Never stopped">
          <h2>Never stopped · the system, Prompting Time, Trubbish, and this chat's agent</h2>
          <ul>
            <For each={never()} keyed={(group: MemoryGroup) => group.id}>
              {(group) => (
                <li class="t-row" data-key={group().id} aria-current={props.store.state.memoryCurrent === group().id ? "true" : undefined}>
                  <GroupRow group={group()} />
                </li>
              )}
            </For>
          </ul>
        </section>
      </Show>
    </section>
  );
}

/** Marks the group `id` in All groups, opening it, and scrolls its row into view. */
function showGroup(store: PageStore, id: string) {
  store.pointGroup(id);
  queueMicrotask(() => document.querySelector(`[data-key="${CSS.escape(id)}"]`)?.scrollIntoView({ block: "center", behavior: "smooth" }));
}

/** The notice for a group that has held a full core `BUSY_NOTICE_SECONDS` or more: how long, what
 * and where, its CPU and why Trubbish rates it so; Show marks its row, and Ask the agent asks
 * about it in a new chat. */
function BusyNotice(props: { store: PageStore; group: MemoryGroup }) {
  const why = () => props.group.verdict.reasons.join("; ");
  return (
    <section class="t-notice" aria-label="Busy">
      <p>
        <strong>{`Busy for ${busyFor(props.group.busy_seconds)}:`}</strong> <code>{props.group.label}</code>
        {`${props.group.where ? ` in ${props.group.where}` : ""}, ${Math.round(props.group.cpu_percent)}% CPU${why() ? `, ${why()}` : ""}.`}
      </p>
      <div class="t-notice-actions">
        <Button onClick={() => showGroup(props.store, props.group.id)}>Show</Button>
        <Button variant="primary" onClick={() => void props.store.askAgent(`Why is ${named(props.group)} using a full core, and should it stop?`)}>
          Ask the agent
        </Button>
      </div>
    </section>
  );
}

/** The memory map: area is memory held, color the verdict, its largest groups. A tile picked marks
 * its group in All groups. */
function MemoryMap(props: { store: PageStore; memory: MemoryResponse }) {
  const select = (id: string) => {
    if (id !== "everything-else") showGroup(props.store, id);
  };
  return (
    <section class="t-map" aria-label="Memory map">
      <Treemap
        label="Memory map: area is memory held"
        tiles={memoryTiles(props.memory.groups, props.memory.stopping, props.store.state.justStopped)}
        height={200}
        format={size}
        selected={props.store.state.memoryCurrent ?? undefined}
        onSelect={select}
        legend={[
          { tone: "danger", label: "Can be stopped" },
          { tone: "warning", label: "Check first" },
          { tone: "neutral", label: "Never stopped" },
        ]}
      />
    </section>
  );
}

/** The Memory tab, calm like Disk's: a notice for a group busy `BUSY_NOTICE_SECONDS` or more;
 * pressure, used memory and swap, and the Mac's CPU; the last 24 h; the memory map; a stop under
 * way or the last one; then All groups, closed until opened. */
export function Memory(props: { store: PageStore }) {
  const memory = () => props.store.state.memory;
  const action = () => props.store.state.memoryAction;
  const visibleGroups = () => {
    const stopped = stoppedIds(memory()?.stopping ?? null);
    return (memory()?.groups ?? []).filter((group) => !stopped.includes(group.id));
  };
  return (
    <>
      {/* The page's h1, as the Disk tab's summary starts with, so each tab's headings start at one. */}
      <div class="t-heading">
        <h1>Trubbish</h1>
      </div>
      <Show when={props.store.state.memoryError}>
        {(error) => (
          <div class="t-load-error">
            <p class="t-error" role="alert">
              {error()}
            </p>
            <Button onClick={() => props.store.reloadMemory()}>Try again</Button>
          </div>
        )}
      </Show>
      <Show
        when={memory()}
        fallback={
          <Show when={!props.store.state.memoryError}>
            <p class="t-quiet">Reading memory…</p>
          </Show>
        }
      >
        {(memory) => (
          <>
            <Show when={busyNow(memory())}>{(group) => <BusyNotice store={props.store} group={group()} />}</Show>
            <section class="t-summary" aria-label="Memory">
              <MemoryHeader memory={memory()} busy={busyNow(memory()) !== undefined} />
              <Show when={action()}>
                {(action) => (
                  <p class={action().state === "failed" ? "t-error" : "t-quiet"} role={action().state === "failed" ? "alert" : "status"}>
                    {action().words}
                  </p>
                )}
              </Show>
            </section>
            <Show when={memory().history.length >= 2}>
              <div class="t-memory-chart">
                <ViewBlock source={JSON.stringify(memoryView(memory().history))} chartHeight={120} />
                <Show when={pressureRuns(memory().history).length > 0}>
                  <PressureBand history={memory().history} />
                </Show>
              </div>
              <CpuChart history={memory().history} busy={busyNow(memory())} sampledAt={memory().sampled_at} />
            </Show>
            <MemoryMap store={props.store} memory={memory()} />
            <Show when={memory().stopping}>
              {(stopping) => (
                <section class="t-now" aria-label="Now">
                  <StopRow stopping={stopping()} />
                </section>
              )}
            </Show>
            <details class="t-more" open={props.store.state.groupsOpen} onToggle={(event) => props.store.showGroups(event.currentTarget.open)}>
              <summary>All groups ({visibleGroups().length})</summary>
              <div class="t-more-body">
                <Groups store={props.store} groups={visibleGroups()} />
              </div>
            </details>
          </>
        )}
      </Show>
    </>
  );
}
