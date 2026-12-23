import { BulkProgress } from "solid-ditto";
import type { Cleaning, CleaningItem } from "./api.gen";
import { size } from "./format";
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

/** What became of each item, failures as words: such as "2 deleted · skipped …/target: cargo
 * (process 41) works in its project · 1 not cleaned, still selected". */
export function outcomeWords(cleaning: Cleaning): string {
  const count = (state: CleaningItem["state"]) => cleaning.items.filter((item) => item.state === state).length;
  const words: string[] = [];
  if (count("deleted") > 0) words.push(`${count("deleted")} deleted`);
  if (count("trashed") > 0) words.push(`${count("trashed")} moved to the Trash`);
  if (count("held") > 0) words.push(`${count("held")} held by Prompting Time`);
  for (const item of cleaning.items) {
    if (item.state === "skipped") words.push(`skipped ${item.name}: ${item.says ?? "it changed"}`);
    if (item.state === "failed") words.push(`failed ${item.name}: ${item.says ?? "no reason given"}`);
  }
  if (count("waiting") > 0) words.push(`${count("waiting")} not cleaned, still selected`);
  if (cleaning.problem) words.push(cleaning.problem);
  return words.join(" · ");
}

/** The clean under way: the item it's on with its real progress and Stop, then the summary,
 * which stays until dismissed. */
export function CleaningRow(props: { store: PageStore; cleaning: Cleaning }) {
  const current = () => working(props.cleaning);
  const ended = () => props.cleaning.items.filter((item) => item.state !== "waiting" && item.state !== "working").length;
  const removed = () => props.cleaning.items.filter((item) => item.state === "deleted" || item.state === "trashed" || item.state === "held").reduce((sum, item) => sum + item.private, 0);
  const all = () => props.cleaning.items.reduce((sum, item) => sum + item.private, 0);
  const finished = () => props.cleaning.finished_at !== null;
  return (
    <BulkProgress
      class="t-cleaning"
      title={finished() ? "Cleaned" : `Cleaning ${Math.min(ended() + 1, props.cleaning.items.length)} of ${props.cleaning.items.length} · ${size(removed())} of ${size(all())} done`}
      item={current()?.name}
      value={current()?.total ? (current()?.done ?? undefined) : undefined}
      max={current()?.total ?? undefined}
      detail={current() && (current()!.total ? `${current()!.step} · ${busyWords(current()!).replace("Cleaning ", "")}` : (current()!.step ?? undefined))}
      onStop={finished() ? undefined : () => props.store.stopClean()}
      stopping={props.cleaning.stopping}
      summary={
        finished() ? (
          <span class="t-clean-summary">
            <strong>{removedWords(props.cleaning)}</strong>
            <span>{outcomeWords(props.cleaning)}</span>
          </span>
        ) : undefined
      }
      onDismiss={() => props.store.dismissClean()}
    />
  );
}
