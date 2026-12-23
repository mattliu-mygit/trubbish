import { For, Show } from "solid-js";
import { Button } from "solid-ditto";
import type { Held as HeldEntry } from "./api.gen";
import { localTime, size } from "./format";
import type { PageStore } from "./store";

const DAY_MS = 86_400_000;

/** When Prompting Time will delete a held entry, by its local date and how far off that is, such
 * as "deletes on Dec 29 (in 6 days)", seen at `now`. */
export function deletesWords(entry: HeldEntry, now: number = Date.now()): string {
  const on = new Date(entry.deletes_at).toLocaleDateString(undefined, { month: "short", day: "numeric" });
  const days = Math.ceil((entry.deletes_at - now) / DAY_MS);
  if (days <= 0) return `deletes on ${on} (any time now)`;
  return `deletes on ${on} (in ${days === 1 ? "1 day" : `${days} days`})`;
}

/** On Prompting Time's cloud instance, the Check first items a clean moved to Prompting Time's
 * holding folder, each with when Prompting Time deletes it and Put back, which Prompting Time
 * confirms. Shown only while it holds something. */
export function Held(props: { store: PageStore }) {
  const entries = () => props.store.state.held?.entries ?? [];
  const action = () => props.store.state.heldAction;
  return (
    <Show when={entries().length > 0 || action()}>
      <section class="t-held" aria-label="Held">
        <h2>Held by Prompting Time</h2>
        <p class="t-quiet">Check first items a clean moved to Prompting Time's holding folder. Prompting Time deletes each 7 days after it was held, and its space comes back only then.</p>
        <Show when={action()}>
          {(action) => (
            <p class={action().state === "failed" ? "t-error" : "t-quiet"} role={action().state === "failed" ? "alert" : "status"}>
              {action().words}
            </p>
          )}
        </Show>
        <ul>
          <For each={entries()} keyed={(entry: HeldEntry) => entry.held_id}>
            {(entry) => (
              <li class="t-held-row" data-key={entry().held_id}>
                <div>
                  <p class="t-held-path">{entry().path}</p>
                  <p class="t-quiet">
                    {size(entry().bytes)} · {entry().files} {entry().files === 1 ? "file" : "files"} · <span title={localTime(new Date(entry().deletes_at).toISOString())}>{deletesWords(entry())}</span>
                  </p>
                </div>
                <Button onClick={() => props.store.putBack(entry().held_id)} disabled={action()?.state === "running"} aria-label={`Put back ${entry().path}`}>
                  Put back
                </Button>
              </li>
            )}
          </For>
        </ul>
      </section>
    </Show>
  );
}
