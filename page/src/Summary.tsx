import { createSignal, onCleanup, Show } from "solid-js";
import { BulkProgress, Button, formatElapsed } from "solid-ditto";
import type { Node, ScanProgress, ViewResponse } from "./api.gen";
import { count, localTime, size } from "./format";
import { History } from "./History";
import type { PageStore } from "./store";

/** How many folders beneath `nodes` Trubbish couldn't read. */
export function unreadableCount(nodes: Node[]): number {
  return nodes.reduce((count, node) => count + (node.unreadable ? 1 : 0) + unreadableCount(node.children), 0);
}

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
  return <BulkProgress class="t-scanning" title={scanTitle(progress(), props.again)} detail={progress() ? scanDetail(progress()!, elapsed() || 0) : undefined} />;
}

/** What the scan found: what can be deleted, free and used space, when it scanned, and the
 * 30-day chart. */
export function Verdict(props: { view: ViewResponse }) {
  const scan = () => props.view.scan!;
  return (
    <div class="t-verdict">
      <div class="t-verdict-words">
        <Show when={props.view.totals}>{(totals) => <p class="t-big">{size(totals().can_be_deleted)} can be deleted</p>}</Show>
        <p class="t-space">
          {[
            `${size(scan().space.free)} free of ${size(scan().space.total)}`,
            `${size(scan().space.total - scan().space.free)} used`,
            props.view.totals && `${size(props.view.totals.check_first)} to check first`,
            `scanned ${localTime(scan().finished_at)}`,
          ]
            .filter(Boolean)
            .join(" · ")}
        </p>
      </div>
      <History history={props.view.history} />
    </div>
  );
}

/** Free and used space when Trubbish last scanned, when that was, Scan now, and what keeps a scan
 * from running or from seeing everything. While a scan runs again, `rescanning`, the last scan's
 * verdict moves into its folded section (LastScan). */
export function Summary(props: { store: PageStore; view: ViewResponse; rescanning?: boolean }) {
  const scan = () => props.view.scan;
  const unreadable = () => unreadableCount(scan()?.roots ?? []);
  const action = () => props.store.state.action;
  return (
    <section class="t-summary" aria-label="Summary">
      <div class="t-heading">
        <h1>Trubbish</h1>
        <Show
          when={props.view.running}
          fallback={
            <Button variant="primary" onClick={() => props.store.start()} disabled={action()?.state === "running"}>
              Start
            </Button>
          }
        >
          <Button onClick={() => props.store.scanNow()} disabled={props.view.scanning_since !== null || action()?.state === "running"}>
            Scan now
          </Button>
        </Show>
      </div>
      <Show when={!props.rescanning}>
        <Show when={scan()} fallback={<p class="t-quiet">{props.view.running ? "Trubbish is measuring your disk for the first time; this takes a few minutes." : "No scan yet."}</p>}>
          <Verdict view={props.view} />
        </Show>
      </Show>
      <Show when={props.view.scanning_since}>
        <ScanRow store={props.store} again={scan() !== null} />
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
      <Show when={unreadable() > 0}>
        <details class="t-quiet t-unreadable">
          <summary>
            {unreadable() === 1 ? "1 folder is" : `${unreadable()} folders are`} Not readable, so their sizes are left out. <span class="t-why">Why?</span>
          </summary>
          <p>macOS keeps them from apps without Full Disk Access. To measure them, turn on Prompting Time in System Settings → Privacy & Security → Full Disk Access.</p>
        </details>
      </Show>
    </section>
  );
}
