import { For, Show } from "solid-js";
import { Button } from "solid-ditto";
import type { Cleaning, CleaningItem } from "./api.gen";
import { size } from "./format";
import { fromHome, middleTruncate } from "./paths";
import type { PageStore } from "./store";

/** The item the remover is on, if any. */
export const working = (cleaning: Cleaning | null): CleaningItem | undefined => cleaning?.items.find((item) => item.state === "working");

/** What the remover does to the item: deleting it, moving it to the Trash, or holding it. */
export const verb = (item: CleaningItem) => (item.to_trash ? "moving to the Trash" : item.to_hold ? "holding" : "deleting");

/** How far the item is, such as "41%"; null when the work can't say. */
const percent = (item: CleaningItem) => (item.done !== null && item.total ? `${Math.floor((100 * item.done) / item.total)}%` : null);

/** What the remover does to the item and how far it is, such as "Deleting… 41%", for its disk map
 * tile; "Deleting…" when the work can't say. */
export function busyWords(item: CleaningItem): string {
  const doing = verb(item);
  return [`${doing[0].toUpperCase()}${doing.slice(1)}…`, percent(item)].filter(Boolean).join(" ");
}

/** The states of an item that went from where it was. */
const WENT: CleaningItem["state"][] = ["deleted", "trashed", "held"];
const went = (item: CleaningItem) => WENT.includes(item.state);

/** Docker's items, by their IDs, such as `docker:volume:app_db`: they live in Docker's own disk
 * image, so removing one frees nothing on the volume until that image compacts. */
const inDocker = (item: CleaningItem) => item.id.startsWith("docker:");

const bytesOf = (cleaning: Cleaning, state: CleaningItem["state"], docker = false) =>
  cleaning.items.filter((item) => item.state === state && inDocker(item) === docker).reduce((sum, item) => sum + item.private, 0);

/** The volume's free bytes as the clean goes: before it, plus what each item it deleted frees,
 * until it ends and says what the volume has; `scanned` without a clean, or with no reading. What
 * goes to the Trash or is held, and Docker's items, free nothing yet. */
export function liveFree(scanned: number, cleaning: Cleaning | null): number {
  if (cleaning === null) return scanned;
  if (cleaning.finished_at !== null) return cleaning.free_after ?? scanned;
  if (cleaning.free_before === null) return scanned;
  return cleaning.free_before + bytesOf(cleaning, "deleted");
}

/** What the clean shown freed, if it started on `now`'s day: what the volume gained once it ends,
 * or what its deletions free so far; 0 otherwise. */
export function freedToday(cleaning: Cleaning | null, now: Date = new Date()): number {
  if (cleaning === null || cleaning.free_before === null || new Date(cleaning.started_at).toDateString() !== now.toDateString()) return 0;
  return Math.max(0, liveFree(cleaning.free_before, cleaning) - cleaning.free_before);
}

/** What a finished clean removed, by how, and the change in free space: such as
 * "Deleted 18.0 GiB · Removed from Docker 140 GiB (stays inside Docker's disk image until it
 * compacts) · Freed 15.8 GiB". Docker's items count apart, since their space comes back only when
 * Docker's disk image compacts; what Prompting Time holds, like what's in the Trash, frees nothing
 * until it goes. */
export function removedWords(cleaning: Cleaning): string {
  const fromDocker = cleaning.items.some((item) => inDocker(item) && item.state === "deleted");
  const words: string[] = [];
  if (!fromDocker || !cleaning.items.every(inDocker)) words.push(`Deleted ${size(bytesOf(cleaning, "deleted"))}`);
  if (fromDocker) words.push(`Removed from Docker ${size(bytesOf(cleaning, "deleted", true))} (stays inside Docker's disk image until it compacts)`);
  if (cleaning.items.some((item) => item.to_trash)) words.push(`Moved to Trash ${size(bytesOf(cleaning, "trashed"))}`);
  if (cleaning.items.some((item) => item.to_hold)) words.push(`Held ${size(bytesOf(cleaning, "held"))}, freed only when Prompting Time deletes it after 7 days`);
  if (cleaning.free_before !== null && cleaning.free_after !== null) words.push(`Freed ${size(Math.max(0, cleaning.free_after - cleaning.free_before))}`);
  return words.join(" · ");
}

/** Free space before the clean and after it, such as "Free space 54 GiB → 352 GiB"; null when
 * Trubbish couldn't read it, or nothing was removed. */
export function freeWords(cleaning: Cleaning): string | null {
  if (cleaning.free_before === null || cleaning.free_after === null) return null;
  return `Free space ${size(cleaning.free_before)} → ${size(cleaning.free_after)}`;
}

/** What a finished clean removed, each item with its size, largest first: deleted, moved to the
 * Trash, or held by Prompting Time. */
export function removedItems(cleaning: Cleaning): CleaningItem[] {
  return cleaning.items.filter(went).sort((a, b) => b.private - a.private);
}

/** A failure's or a skip's reason in a few words, its command's path cut to its name, such as
 * "cargo failed (exit 101)" for "/opt/rustup/bin/cargo failed (exit status: 101): error: …"; the
 * first line, at most 120 characters, of anything else. */
export function shortReason(says: string): string {
  const line = says.split("\n")[0];
  const command = /^(?:\S*\/)?(\S+) failed \(exit status: (\d+)\)/.exec(line);
  if (command) return `${command[1]} failed (exit ${command[2]})`;
  return line.length > 120 ? `${line.slice(0, 119)}…` : line;
}

/** An item that failed or was skipped, with its reason in a few words and the whole of it. */
type Problem = { id: string; name: string; words: string; whole: string | null };

/** What became of the items: the counts first, such as "15 deleted · 4 failed · 1 not cleaned,
 * still selected", then each item that failed or was skipped, with its reason in a few words and
 * the whole of it, such as a command's stderr, when there is more. */
export function outcome(cleaning: Cleaning): { counts: string; problems: Problem[] } {
  const count = (state: CleaningItem["state"]) => cleaning.items.filter((item) => item.state === state).length;
  const counts = (
    [
      ["deleted", "deleted"],
      ["trashed", "moved to the Trash"],
      ["held", "held by Prompting Time"],
      ["failed", "failed"],
      ["skipped", "skipped"],
      ["waiting", "not cleaned, still selected"],
    ] as const
  )
    .filter(([state]) => count(state) > 0)
    .map(([state, words]) => `${count(state)} ${words}`);
  const problems = cleaning.items
    .filter((item) => item.state === "failed" || item.state === "skipped")
    .map((item) => {
      const says = item.says ?? (item.state === "skipped" ? "it changed" : "no reason given");
      const words = shortReason(says);
      return { id: item.id, name: item.name, words: `${item.state === "skipped" ? "skipped" : "failed"}: ${words}`, whole: says.trim() === words ? null : says };
    });
  return { counts: [...counts, cleaning.problem].filter(Boolean).join(" · "), problems };
}

/** The last few items the clean ended, newest first: what went, with a check and its size; while
 * it runs, what was skipped or failed too, in a few words; at most `max`. A finished clean says
 * what it skipped or failed apart, with the whole of each reason. */
export function doneLines(cleaning: Cleaning, max = 5): { id: string; name: string; went: boolean; words: string }[] {
  const ended = cleaning.items.filter((item) => went(item) || ((item.state === "skipped" || item.state === "failed") && cleaning.finished_at === null));
  return ended
    .reverse()
    .slice(0, max)
    .map((item) => ({ id: item.id, name: item.name, went: went(item), words: went(item) ? size(item.private) : `${item.state}: ${shortReason(item.says ?? (item.state === "skipped" ? "it changed" : "no reason given"))}` }));
}

/** The last few items the clean ended (`doneLines`), and how many more. */
function DoneList(props: { cleaning: Cleaning; shown: (name: string) => string }) {
  const lines = () => doneLines(props.cleaning);
  const all = () => props.cleaning.items.filter((item) => went(item) || ((item.state === "skipped" || item.state === "failed") && props.cleaning.finished_at === null)).length;
  return (
    <Show when={lines().length > 0}>
      <ul class="t-done" aria-label="Done">
        <For each={lines()} keyed={(line: { id: string }) => line.id}>
          {(line) => (
            <li data-went={line().went ? "" : undefined} title={line().name}>
              <span aria-hidden="true">{line().went ? "✓" : "–"}</span> {props.shown(line().name)} <span class="t-quiet">{line().words}</span>
            </li>
          )}
        </For>
        <Show when={all() > lines().length}>
          <li class="t-quiet">and {all() - lines().length} more</li>
        </Show>
      </ul>
    </Show>
  );
}

/** The clean under way, or the last one until dismissed, saying so when the chat's agent ran it.
 * While it runs: Now, the item it's on, from the home folder `home`, and how far it is, what it has
 * removed of the whole and how many items have ended, with Stop; then the last few it ended. Once
 * it ends: what it removed and freed, free space before → after, what became of the items, each
 * item that went with its size behind What went, what was kept and why with each whole reason
 * behind Details, and Dismiss. */
export function CleaningRow(props: { store: PageStore; cleaning: Cleaning; home?: string }) {
  const shown = (name: string) => middleTruncate(fromHome(name, props.home), 50);
  const current = () => working(props.cleaning);
  const ended = () => props.cleaning.items.filter((item) => item.state !== "waiting" && item.state !== "working").length;
  const removed = () => props.cleaning.items.filter(went).reduce((sum, item) => sum + item.private, 0);
  const all = () => props.cleaning.items.reduce((sum, item) => sum + item.private, 0);
  const finished = () => props.cleaning.finished_at !== null;
  const by = () => (props.cleaning.by_agent ? "The agent is cleaning" : "Cleaning");
  return (
    <div class="t-cleaning" data-finished={finished() ? "" : undefined}>
      <Show
        when={finished()}
        fallback={
          <div class="t-now-line">
            <p class="t-now-what">
              <span class="t-now-label">Now</span>
              <Show when={current()} fallback={<span>{props.cleaning.stopping ? "Stopping…" : "Starting the next item…"}</span>}>
                {(item) => (
                  <span title={item().name}>
                    {verb(item())} <span class="t-now-path">{shown(item().name)}</span>
                    <Show when={percent(item())}>{(done) => <span class="t-quiet"> · {done()}</span>}</Show>
                  </span>
                )}
              </Show>
            </p>
            <Button onClick={() => props.store.stopClean()} disabled={props.cleaning.stopping}>
              {props.cleaning.stopping ? "Stopping…" : "Stop"}
            </Button>
            <p class="t-quiet t-now-counts">
              {[`${by()}: ${size(removed())} of ${size(all())}`, `${ended()} of ${props.cleaning.items.length} items`, props.cleaning.stopping && "stops after this item"].filter(Boolean).join(" · ")}
            </p>
          </div>
        }
      >
        <div class="t-clean-summary">
          <div class="t-now-line">
            <p>
              <strong>{removedWords(props.cleaning)}</strong>
            </p>
            <Button onClick={() => props.store.dismissClean()}>
              Dismiss
            </Button>
          </div>
          <p class="t-quiet">
            {[props.cleaning.by_agent && "Cleaned by the agent", freeWords(props.cleaning), outcome(props.cleaning).counts, props.cleaning.items.some(went) && "other sizes are from the last scan, until Scan now"].filter(Boolean).join(" · ")}
          </p>
          <Show when={removedItems(props.cleaning).length > 0}>
            <details class="t-clean-removed">
              <summary>What went</summary>
              <ul aria-label="What went">
                <For each={removedItems(props.cleaning)} keyed={(item: CleaningItem) => item.id}>
                  {(item) => (
                    <li title={item().name}>
                      {shown(item().name)} — {item().state === "trashed" ? "moved to the Trash" : item().state === "held" ? "held" : inDocker(item()) ? "removed from Docker" : "deleted"}, {size(item().private)}
                    </li>
                  )}
                </For>
              </ul>
            </details>
          </Show>
          <Show when={outcome(props.cleaning).problems.length > 0}>
            <p class="t-clean-kept">Kept and why</p>
            <ul class="t-clean-problems" aria-label="Kept and why">
              {/* Keyed by the item: each read of the clean's progress makes new problems, and a
                  remounted line would close the Details Matt opened. */}
              <For each={outcome(props.cleaning).problems} keyed={(problem: Problem) => problem.id}>
                {(problem) => (
                  <li title={problem().name}>
                    {shown(problem().name)} — {problem().words}
                    <Show when={problem().whole}>
                      {(whole) => (
                        <details>
                          <summary>Details</summary>
                          <pre>{whole()}</pre>
                        </details>
                      )}
                    </Show>
                  </li>
                )}
              </For>
            </ul>
          </Show>
        </div>
      </Show>
      <DoneList cleaning={props.cleaning} shown={shown} />
    </div>
  );
}
