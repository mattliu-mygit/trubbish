import { Show } from "solid-js";
import { Button } from "solid-ditto";
import type { Node, ViewResponse } from "./api.gen";
import { localTime, size } from "./format";
import { History } from "./History";
import type { PageStore } from "./store";

/** How many folders beneath `nodes` Trubbish couldn't read. */
export function unreadableCount(nodes: Node[]): number {
  return nodes.reduce((count, node) => count + (node.unreadable ? 1 : 0) + unreadableCount(node.children), 0);
}

/** Free and used space when Trubbish last scanned, when that was, Scan now, and what keeps a scan
 * from running or from seeing everything. */
export function Summary(props: { store: PageStore; view: ViewResponse }) {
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
      <Show when={scan()} fallback={<p class="t-quiet">{props.view.running ? "No scan yet. Trubbish scans as it starts." : "No scan yet."}</p>}>
        {(scan) => (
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
        )}
      </Show>
      <Show when={props.view.scanning_since}>{(since) => <p class="t-quiet" role="status">Scanning since {localTime(since())}…</p>}</Show>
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
        <p class="t-quiet">
          {unreadable() === 1 ? "1 folder is" : `${unreadable()} folders are`} Not readable: macOS keeps them from apps without Full Disk Access, so their sizes are left out. To measure them, turn on Prompting Time in System Settings → Privacy & Security → Full Disk Access.
        </p>
      </Show>
    </section>
  );
}
