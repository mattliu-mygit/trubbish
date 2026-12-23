import { For, Show } from "solid-js";
import { BulkProgress } from "solid-ditto";
import type { Cleaning, CleaningItem } from "./api.gen";
import { size } from "./format";
import { fromHome, middleTruncate } from "./paths";
import type { PageStore } from "./store";

/** The item the remover is on, if any. */
export const working = (cleaning: Cleaning | null): CleaningItem | undefined => cleaning?.items.find((item) => item.state === "working");

/** How far the item is, such as "Cleaning 41%", for its disk map tile; "Cleaning…" when the work
 * can't say. */
export function busyWords(item: CleaningItem): string {
  return item.done !== null && item.total ? `Cleaning ${Math.floor((100 * item.done) / item.total)}%` : "Cleaning…";
}

/** Docker's items, by their IDs, such as `docker:volume:app_db`: they live in Docker's own disk
 * image, so removing one frees nothing on the volume until that image compacts. */
const inDocker = (item: CleaningItem) => item.id.startsWith("docker:");

const bytesOf = (cleaning: Cleaning, state: CleaningItem["state"], docker = false) =>
  cleaning.items.filter((item) => item.state === state && inDocker(item) === docker).reduce((sum, item) => sum + item.private, 0);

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
  return cleaning.items.filter((item) => item.state === "deleted" || item.state === "trashed" || item.state === "held").sort((a, b) => b.private - a.private);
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

/** What became of the items: the counts first, such as "15 deleted · 4 failed · 1 not cleaned,
 * still selected", then each item that failed or was skipped, with its reason in a few words and
 * the whole of it, such as a command's stderr, when there is more. */
export function outcome(cleaning: Cleaning): { counts: string; problems: { id: string; name: string; words: string; whole: string | null }[] } {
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

/** The clean under way, saying so when the chat's agent ran it: the item it's on, from the home folder `home`, with its real progress and
 * Stop, then the summary, which stays until dismissed: what went by how, free space before → after,
 * the counts, each item that went with its size, and what was kept and why. */
export function CleaningRow(props: { store: PageStore; cleaning: Cleaning; home?: string }) {
  const shown = (name: string) => middleTruncate(fromHome(name, props.home), 50);
  const current = () => working(props.cleaning);
  const ended = () => props.cleaning.items.filter((item) => item.state !== "waiting" && item.state !== "working").length;
  const removed = () => props.cleaning.items.filter((item) => item.state === "deleted" || item.state === "trashed" || item.state === "held").reduce((sum, item) => sum + item.private, 0);
  const all = () => props.cleaning.items.reduce((sum, item) => sum + item.private, 0);
  const finished = () => props.cleaning.finished_at !== null;
  return (
    <BulkProgress
      class="t-cleaning"
      title={finished() ? "Cleaned" : `${props.cleaning.by_agent ? "The agent is cleaning" : "Cleaning"} ${Math.min(ended() + 1, props.cleaning.items.length)} of ${props.cleaning.items.length} · ${size(removed())} of ${size(all())} done`}
      item={current() && shown(current()!.name)}
      value={current()?.total ? (current()?.done ?? undefined) : undefined}
      max={current()?.total ?? undefined}
      detail={current() && (current()!.total ? `${current()!.step} · ${busyWords(current()!).replace("Cleaning ", "")}` : (current()!.step ?? undefined))}
      onStop={finished() ? undefined : () => props.store.stopClean()}
      stopping={props.cleaning.stopping}
      summary={
        finished() ? (
          <span class="t-clean-summary">
            <strong>{removedWords(props.cleaning)}</strong>
            <Show when={props.cleaning.by_agent}>
              <span>Cleaned by the agent</span>
            </Show>
            <Show when={freeWords(props.cleaning)}>{(words) => <span>{words()}</span>}</Show>
            <span>{outcome(props.cleaning).counts}</span>
            <Show when={removedItems(props.cleaning).length > 0}>
              <details class="t-clean-removed">
                <summary>What went</summary>
                <ul aria-label="What went">
                  <For each={removedItems(props.cleaning)}>
                    {(item) => (
                      <li title={item.name}>
                        {shown(item.name)} — {item.state === "trashed" ? "moved to the Trash" : item.state === "held" ? "held" : inDocker(item) ? "removed from Docker" : "deleted"}, {size(item.private)}
                      </li>
                    )}
                  </For>
                </ul>
              </details>
            </Show>
            <Show when={props.cleaning.items.some((item) => item.state === "deleted" || item.state === "trashed" || item.state === "held")}>
              <span class="t-quiet">What went has left the lists; other sizes are from the last scan, until Scan now.</span>
            </Show>
            <Show when={outcome(props.cleaning).problems.length > 0}>
              <p class="t-clean-kept">Kept and why</p>
              <ul class="t-clean-problems" aria-label="Kept and why">
                <For each={outcome(props.cleaning).problems}>
                  {(problem) => (
                    <li title={problem.name}>
                      {shown(problem.name)} — {problem.words}
                      <Show when={problem.whole}>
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
          </span>
        ) : undefined
      }
      onDismiss={() => props.store.dismissClean()}
    />
  );
}
