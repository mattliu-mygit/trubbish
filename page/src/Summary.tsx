import { createSignal, onCleanup, Show } from "solid-js";
import { BulkProgress, Button } from "solid-ditto";
import type { ScanProgress, ViewResponse } from "./api.gen";
import { CleaningRow } from "./Cleaning";
import { count, formatElapsed, shortTime, size } from "./format";
import { History } from "./History";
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

/** What the scan found: free space first, which a full disk is about; then what can be deleted
 * and what to check first; used space and when it scanned; and the chart of free space. While a
 * scan runs again, it says the view is the last scan's; while a clean runs, its progress above
 * stands for what can be deleted, which the clean is changing. */
export function Verdict(props: { view: ViewResponse; cleaning: boolean }) {
  const scan = () => props.view.scan!;
  const again = () => props.view.scanning_since !== null;
  return (
    <div class="t-verdict">
      <div class="t-verdict-words">
        <p class="t-big">
          {size(scan().space.free)} free of {size(scan().space.total)}
        </p>
        <Show when={!props.cleaning && props.view.totals}>
          {(totals) => (
            <p class="t-offer">
              <strong>{size(totals().can_be_deleted)} can be deleted</strong> · {size(totals().check_first)} to check first
            </p>
          )}
        </Show>
        <p class="t-quiet">
          {size(scan().space.total - scan().space.free)} used · {again() ? `last scan ${shortTime(scan().finished_at)}; this view updates when the new one ends` : `scanned ${shortTime(scan().finished_at)}`}
        </p>
      </div>
      <History history={props.view.history} />
    </div>
  );
}

/** Free and used space when Trubbish last scanned, when that was, Scan now, and what keeps a scan
 * from running or from seeing everything. Before the first scan, Scan now is the page's one call
 * to action, since Trubbish scans only when asked. A clean under way, or the last one until dismissed,
 * shows first. A scan under way is one line over the last scan's verdict, its map so far and its
 * log behind Details; the first scan, with nothing else to show, shows them open. */
export function Summary(props: { store: PageStore; view: ViewResponse }) {
  const scan = () => props.view.scan;
  const action = () => props.store.state.action;
  const scanning = () => props.view.scanning_since !== null;
  const cleaning = () => props.store.state.cleaning;
  const cleaningRuns = () => cleaning() !== null && cleaning()!.finished_at === null;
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
      <Show when={cleaning()}>{(cleaning) => <CleaningRow store={props.store} cleaning={cleaning()} home={scan()?.roots[0]?.name} />}</Show>
      <Show when={scanning()}>
        <ScanRow store={props.store} again={scan() !== null} />
        <Show when={props.store.state.scanProgress}>{(progress) => <Scanning store={props.store} progress={progress()} open={scan() === null} />}</Show>
      </Show>
      <Show when={scan()} fallback={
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
        }>
        <Verdict view={props.view} cleaning={cleaningRuns()} />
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
