import { createSignal, For, onCleanup, Show, untrack } from "solid-js";
import { formatElapsed } from "solid-ditto";
import { Treemap } from "solid-ditto/viz";
import type { ScanLogLine, ScanProgress, ScanStep, ScanTile } from "./api.gen";
import { count, size } from "./format";
import type { PageStore } from "./store";
import { distinctLabels, type PathTile, pathsByName, showPath } from "./tileNames";

/** A tile's label: a folder in the home folder by its path in it, such as `repos`; else its whole
 * path, such as `/private/tmp/build`. A child's is its path in its folder's. */
function labelOf(path: string, from?: string): string {
  if (from && path.startsWith(`${from}/`)) return path.slice(from.length + 1);
  return path.startsWith("~/") ? path.slice(2) : path;
}

/**
 * The map of a running scan from its tiles: each folder in a root a group of the largest folders
 * in it the walk finished, the rest of it, its files and smaller folders, as "other". A folder
 * still being walked shows what it has counted so far, its "other" striped "scanning… so far".
 * Every tile is gray: verdicts come once the scan has checked its items. Names that repeat, such
 * as many worktrees' `target`, take their folder's name, such as `app/target`.
 */
export function liveTiles(tiles: ScanTile[]): PathTile[] {
  const drawn = tiles.map((tile): PathTile => {
    const id = `live:${tile.path}`;
    if (tile.rest) return { id, label: `${count(tile.folded, "smaller folder")} in ${tile.path}`, value: tile.private };
    const label = labelOf(tile.path);
    const busy = tile.busy ? "scanning… so far" : undefined;
    const children: PathTile[] = tile.children.map((child) => ({ id: `live:${child.path}`, label: labelOf(child.path, tile.path), value: child.private, path: child.path }));
    if (children.length === 0) return { id, label, value: tile.private, busy, path: tile.path };
    const left = tile.private - children.reduce((sum, child) => sum + child.value, 0);
    if (left > 0) children.push({ id: `${id}:other`, label: "other", value: left, busy });
    return { id: `group:${id}`, label, value: tile.private, children, path: tile.path };
  });
  return distinctLabels(drawn);
}

const STEP_WORDS: Record<ScanStep, string> = { walking: "walking", checking: "checking items", saving: "saving" };

/** How a running scan goes beyond what the line above the map counts, such as "42,000 files/s ·
 * in ~/repos/app · walking 1 min 12 s", the step's time going on from `elapsedMs`, the scan's. */
export function scanCounts(progress: ScanProgress, elapsedMs: number): string {
  const step = progress.steps.at(-1);
  const stepMs = Math.max(0, elapsedMs - (step?.after_seconds ?? 0) * 1000);
  return [
    progress.step === "walking" && progress.files_per_second > 0 && `${progress.files_per_second.toLocaleString("en-US")} files/s`,
    progress.current && `in ${progress.current}`,
    `${STEP_WORDS[progress.step]} ${formatElapsed(stepMs)}`,
  ]
    .filter(Boolean)
    .join(" · ");
}

/** A log line's local time of day, as the rest of the page writes times, such as "10:42:07 AM";
 * the text itself when it isn't a time. */
function timeOfDay(at: string): string {
  const date = new Date(at);
  return Number.isNaN(date.getTime()) ? at : date.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit", second: "2-digit" });
}

/** A scan under way's details: the disk map so far, how fast it goes, and the log of what it has
 * seen, newest first. `open` at first for the first scan, which has nothing else to show; behind
 * Details while the last scan's map and list show. */
export function Scanning(props: { store: PageStore; progress: ScanProgress; open: boolean }) {
  // Trubbish writes its progress at most once a second, so the time goes on from when the page
  // read it.
  // `open` only picks how Details starts: the view behind it refreshes while the scan runs, and
  // each refresh must not close what Matt opened.
  const [open, setOpen] = createSignal(untrack(() => props.open));
  const [now, setNow] = createSignal(Date.now());
  const timer = setInterval(() => setNow(Date.now()), 1000);
  onCleanup(() => clearInterval(timer));
  const elapsed = () => props.progress.elapsed_seconds * 1000 + Math.max(0, now() - props.store.state.scanProgressAt);
  const log = () => [...props.progress.log].reverse();
  const tiles = () => liveTiles(props.progress.tiles);
  const paths = () => pathsByName(tiles(), size);
  return (
    <details class="t-scan-live" aria-label="Scan in progress" open={open()} onToggle={(event) => setOpen(event.currentTarget.open)}>
      <summary>Details: the map so far and what the scan has seen</summary>
      <section class="t-map" aria-label="Disk map so far" onMouseOver={showPath(paths)} onFocusIn={showPath(paths)}>
        <Show when={props.progress.tiles.length > 0} fallback={<p class="t-quiet">The map fills in as the scan finishes each folder.</p>}>
          <Treemap label="Disk map so far: area is the space each folder uses" tiles={tiles()} format={size} legend={[{ tone: "neutral", label: "Not labeled yet: verdicts come once the scan checks its items" }]} />
        </Show>
      </section>
      <p class="t-quiet t-scan-counts">{scanCounts(props.progress, elapsed())}</p>
      <ol class="t-scan-log" aria-label="What the scan has seen">
        {/* Keyed by the line's time and words: each read of the progress makes new lines, and the
            log keeps only the last 50, so a line's place shifts as old ones drop. */}
        <For each={log()} keyed={(line: ScanLogLine) => `${line.at} ${line.text}`}>
          {(line) => (
            <li>
              <time datetime={line().at}>{timeOfDay(line().at)}</time> {line().text}
            </li>
          )}
        </For>
      </ol>
    </details>
  );
}
