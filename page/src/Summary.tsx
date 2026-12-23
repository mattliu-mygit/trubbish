import { createSignal, onCleanup, Show } from "solid-js";
import { BulkProgress, Button } from "solid-ditto";
import type { Cleaning, ScanProgress, ViewResponse } from "./api.gen";
import { CleaningRow, freedToday, liveFree } from "./Cleaning";
import { count, formatElapsed, shortTime, size } from "./format";
import { Scanning } from "./Scanning";
import type { PageStore } from "./store";

/** The folder a scan walks as words: "your home folder", "the temporary folder", or its path. */
export function rootWords(root: string): string {
  if (root === "/tmp" || root === "/private/tmp") return "the temporary folder";
  if (/^\/(Users|home)\/[^/]+$/.test(root)) return "your home folder";
  return root;
}

/** What a running scan does, such as "Scanning your home folder…", or with a scan already shown
 * "Scanning again: your home folder…". */
export function scanTitle(progress: ScanProgress | null, again: boolean): string {
  const doing = progress === null ? null : progress.step === "checking" ? "checking what uses each item" : progress.step === "saving" ? "saving" : progress.root && rootWords(progress.root);
  if (again) return doing ? `Scanning again: ${doing}…` : "Scanning again…";
  if (!doing) return "Scanning…";
  if (progress?.step === "checking") return "Checking what uses each item…";
  return progress?.step === "saving" ? "Saving the scan…" : `Scanning ${doing}…`;
}

/** What a running scan has counted, such as "1.2 million files, 310 GiB so far · 48 s". */
export function scanDetail(progress: ScanProgress, elapsedMs: number): string {
  return `${count(progress.files, "file")}, ${size(progress.bytes)} so far · ${formatElapsed(elapsedMs)}`;
}

/** The scan under way: what it walks, what it has counted, and how long it has run, on a striped
 * bar with no fill, since nothing says how much is left. */
function ScanRow(props: { store: PageStore; again: boolean }) {
  const progress = () => props.store.state.scanProgress;
  // Trubbish writes its progress at most once a second and not at all while it checks the
  // items, so the time goes on from when the page read it.
  const [now, setNow] = createSignal(Date.now());
  const timer = setInterval(() => setNow(Date.now()), 1000);
  onCleanup(() => clearInterval(timer));
  const elapsed = () => {
    const read = progress();
    return read && read.elapsed_seconds * 1000 + Math.max(0, now() - props.store.state.scanProgressAt);
  };
  // The first scan says how long it takes, since nothing else shows until it ends.
  const detail = () => [progress() && scanDetail(progress()!, elapsed() || 0), !props.again && "the first scan takes a few minutes"].filter(Boolean).join(" · ") || undefined;
  return <BulkProgress class="t-scanning" title={scanTitle(progress(), props.again)} detail={detail()} />;
}

/** Free space, large, live as a clean goes, with what the clean shown freed today; a bar of used
 * space; then what can be deleted and what to check first, and when Trubbish scanned. While a scan
 * runs again, it says the view is the last scan's; while a clean runs, what can be deleted isn't
 * said, since the clean is changing it. */
export function FreeSpace(props: { view: ViewResponse; cleaning: Cleaning | null }) {
  const scan = () => props.view.scan!;
  const again = () => props.view.scanning_since !== null;
  const total = () => scan().space.total;
  const free = () => Math.min(total(), liveFree(scan().space.free, props.cleaning));
  const used = () => total() - free();
  const freed = () => freedToday(props.cleaning);
  const cleaningRuns = () => props.cleaning !== null && props.cleaning.finished_at === null;
  return (
    <div class="t-free">
      <p class="t-free-line">
        <span class="t-big">
          {size(free())} free of {size(total())}
        </span>
        <Show when={freed() > 0}>
          <span class="t-freed">
            <span aria-hidden="true">▲</span> {size(freed())} freed today
          </span>
        </Show>
      </p>
      <div class="t-bar" role="meter" aria-label="Disk space used" aria-valuemin={0} aria-valuemax={total()} aria-valuenow={used()} aria-valuetext={`${size(used())} used, ${size(free())} free`}>
        <div class="t-bar-used" style={{ "inline-size": `${total() > 0 ? (100 * used()) / total() : 0}%` }} />
      </div>
      <p class="t-quiet">
        {[
          !cleaningRuns() && props.view.totals && `${size(props.view.totals.can_be_deleted)} can be deleted · ${size(props.view.totals.check_first)} to check first`,
          again() ? `last scan ${shortTime(scan().finished_at)}; this view updates when the new one ends` : `scanned ${shortTime(scan().finished_at)}`,
        ]
          .filter(Boolean)
          .join(" · ")}
      </p>
    </div>
  );
}

/** What runs now: a scan, as one line with its map so far and its log behind Details (open for
 * the first scan, which has nothing else to show); or a clean, the item it's on and the last few it
 * ended, or once it ends what it did. Nothing when nothing runs. */
export function Now(props: { store: PageStore; view: ViewResponse }) {
  const scan = () => props.view.scan;
  const scanning = () => props.view.scanning_since !== null;
  return (
    <Show when={scanning() || props.store.state.cleaning}>
      <section class="t-now" aria-label="Now">
        <Show when={props.store.state.cleaning}>{(cleaning) => <CleaningRow store={props.store} cleaning={cleaning()} home={scan()?.roots[0]?.name} />}</Show>
        <Show when={scanning()}>
          <ScanRow store={props.store} again={scan() !== null} />
          <Show when={props.store.state.scanProgress}>{(progress) => <Scanning store={props.store} progress={progress()} open={scan() === null} />}</Show>
        </Show>
      </section>
    </Show>
  );
}

/** Free space and when Trubbish last scanned, Scan now, and what keeps a scan from running or
 * from seeing everything. Before the first scan, Scan now is the page's one call to action, since
 * Trubbish scans only when asked. */
export function Summary(props: { store: PageStore; view: ViewResponse }) {
  const scan = () => props.view.scan;
  const action = () => props.store.state.action;
  const scanning = () => props.view.scanning_since !== null;
  /** Running with no scan yet and none under way: Trubbish scans only when asked, so the page
   * asks for the first one. */
  const firstRun = () => props.view.running && scan() === null && !scanning();
  return (
    <section class="t-summary" aria-label="Summary">
      <div class="t-heading">
        <h1>Trubbish</h1>
        <Show
          when={props.view.running && !firstRun()}
          fallback={
            <Show when={!props.view.running}>
              <Button variant="primary" onClick={() => props.store.start()} disabled={action()?.state === "running"}>
                Start
              </Button>
            </Show>
          }
        >
          <Button
            onClick={() => props.store.scanNow()}
            disabled={scanning() || action()?.state === "running"}
            title={scanning() ? "A scan is running; its results show here when it ends." : action()?.state === "running" ? action()!.words : undefined}
          >
            {scanning() ? "Scanning…" : "Scan now"}
          </Button>
        </Show>
      </div>
      <Show
        when={scan()}
        fallback={
          <Show when={!scanning()}>
            <Show when={firstRun()} fallback={<p class="t-quiet">No scan yet.</p>}>
              <div class="t-first-scan">
                <p>Trubbish hasn't scanned this disk yet. It scans only when you ask, so nothing runs in the background.</p>
                <Button variant="primary" onClick={() => props.store.scanNow()} disabled={action()?.state === "running"}>
                  Scan now
                </Button>
                <p class="t-quiet">Or ask the agent in the chat to scan. A first scan takes a few minutes.</p>
              </div>
            </Show>
          </Show>
        }
      >
        <FreeSpace view={props.view} cleaning={props.store.state.cleaning} />
      </Show>
      <Show when={!props.view.running}>
        <p class="t-quiet">Trubbish isn't running, so it can't scan. Start runs it in Prompting Time.</p>
      </Show>
      <Show when={action()}>
        {(action) => (
          <p class={action().state === "failed" ? "t-error" : "t-quiet"} role={action().state === "failed" ? "alert" : "status"}>
            {action().words}
          </p>
        )}
      </Show>
      <Show when={(scan()?.problems.length ?? 0) > 0}>
        <ul class="t-problems" aria-label="Problems">
          {scan()!.problems.map((problem) => (
            <li class="t-error">{problem}</li>
          ))}
        </ul>
      </Show>
    </section>
  );
}
