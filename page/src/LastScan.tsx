import { createSignal, Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import { Button } from "solid-ditto";
import type { ViewResponse } from "./api.gen";
import { shortTime, size } from "./format";
import type { PageStore } from "./store";
import { Verdict } from "./Summary";

/** The last scan's one-line summary, such as "Last scan 9:58 AM · 173 GiB can be deleted ·
 * 22.9 GiB to check first". */
export function lastScanWords(view: ViewResponse): string {
  return [
    `Last scan ${shortTime(view.scan?.finished_at ?? "")}`,
    view.totals && `${size(view.totals.can_be_deleted)} can be deleted`,
    view.totals && `${size(view.totals.check_first)} to check first`,
  ]
    .filter(Boolean)
    .join(" · ");
}

/**
 * The last scan's view while a new scan runs: one line, with Show to open its verdict, map,
 * items, and folders. What the user picks lasts until the scan ends; the next scan starts folded
 * again. While a clean runs, it stays open, since the clean's progress shows in its items.
 */
export function LastScan(props: { store: PageStore; view: ViewResponse; children: JSX.Element }) {
  // The scan the user opened the last scan during, by when it started.
  const [openDuring, setOpenDuring] = createSignal<string | null>(null);
  const cleaning = () => props.store.state.cleaning !== null && props.store.state.cleaning.finished_at === null;
  const open = () => cleaning() || openDuring() === props.view.scanning_since;
  return (
    <section class="t-last-scan" aria-label="Last scan">
      <div class="t-last-scan-line">
        <h2>{lastScanWords(props.view)}</h2>
        <Show when={!cleaning()}>
          <Button aria-expanded={open() ? "true" : "false"} onClick={() => setOpenDuring(open() ? null : props.view.scanning_since)}>
            <span aria-hidden="true">{open() ? "▾ " : "▸ "}</span>
            {open() ? "Hide" : "Show"}
          </Button>
        </Show>
      </div>
      <Show when={open()}>
        <Verdict view={props.view} />
        {props.children}
      </Show>
    </section>
  );
}
