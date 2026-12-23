import { createSignal, For, Show } from "solid-js";
import { Button, ListRow, Select, SelectableList, TextField } from "solid-ditto";
import type { Item, Verdict } from "./api.gen";
import { shortTime, signedSize, size } from "./format";
import { fromHome, middleTruncate } from "./paths";
import { ItemTree } from "./ItemTree";
import { OldFilesOption } from "./OldFiles";
import { checkFirstRecent, chipWords } from "./verdict";
import { gone, MAX_CLEAN, OLD_FILES, type PageStore, type View } from "./store";

/** The views: filters over the one list of items, so an item can be in several. Written recently
 * and In use or kept show what the other views leave out, such as a worktree with unpushed
 * commits, with why. */
export const VIEWS: { value: View; label: string; shows: (item: Item) => boolean }[] = [
  { value: "can_be_deleted", label: "Can be deleted", shows: (item) => item.verdict.is === "can_be_deleted" },
  { value: "check_first", label: "Check first", shows: (item) => item.verdict.is === "check_first" },
  { value: "unused", label: "Unused", shows: (item) => item.verdict.is === "can_be_deleted" || item.verdict.is === "check_first" },
  { value: "temporary", label: "Temporary", shows: (item) => item.temporary },
  { value: "written_recently", label: "Written recently", shows: (item) => !!item.written_recently },
  { value: "in_use", label: "In use or kept", shows: (item) => (item.verdict.is === "in_use" || item.verdict.is === "kept") && !item.written_recently },
];

/** What cleaning a Check first item written recently costs, from its recent-write check, such as
 * "written 1 h ago — something may still be building here; cleaning means the next build starts
 * from scratch". */
function recentCost(item: Item): string {
  return item.checks.find((check) => check.in_use && check.check === "recent_writes")?.says ?? "written recently — something may still be using it";
}

/** The verdict in words, with why: such as "In use: cargo (process 41) works in it", or for an item
 * only a recent write holds back, "Written recently, offered after 8:30 PM: written 10 h ago; …",
 * or for build output it makes Check first, "Check first · written recently: written 1 h ago — …". */
export function verdictWords(item: Item): string {
  const verdict: Verdict = item.verdict;
  switch (verdict.is) {
    case "can_be_deleted":
      return `Can be deleted: nothing uses it; ${item.why}`;
    case "check_first":
      if (item.written_recently) return `Check first · written recently: ${recentCost(item)}`;
      return `Check first: nothing uses it; ${item.why}`;
    case "in_use":
      if (item.written_recently) {
        const after = shortTime(new Date(item.written_recently.offered_from * 1000).toISOString());
        return `Written recently, offered after ${after}: ${verdict.reasons.join("; ")}`;
      }
      return `In use: ${verdict.reasons.join("; ")}`;
    case "kept":
      return `Kept: ${verdict.why}`;
  }
}

/** What deleting all of `items` would free: an item or folder inside another of them, such as a
 * worktree's `target/`, is already in that one's size, so it isn't added again. Old files
 * (`OLD_FILES`) count as their folder: those of a folder chosen whole, or inside one whose old
 * files or whole are chosen, are already counted, as is a folder offered whole inside one whose old
 * files are chosen, since nothing in it was written recently. */
export function freesTogether(items: { id?: string; path?: string; private: number }[]): number {
  const idOf = (item: { id?: string; path?: string }) => item.id ?? item.path ?? "";
  const pathOf = (id: string) => (id.startsWith(OLD_FILES) ? id.slice(OLD_FILES.length) : id);
  const paths = new Set(items.map((item) => pathOf(idOf(item))));
  const whole = new Set(items.map(idOf).filter((id) => !id.startsWith(OLD_FILES)));
  const inAnother = (id: string) => {
    if (id.startsWith(OLD_FILES) && whole.has(pathOf(id))) return true;
    const path = pathOf(id);
    for (let at = path.lastIndexOf("/"); at > 0; at = path.lastIndexOf("/", at - 1)) {
      if (paths.has(path.slice(0, at))) return true;
    }
    return false;
  };
  return items.reduce((sum, item) => (inAnother(idOf(item)) ? sum : sum + item.private), 0);
}

/** How the item's size changed since the scan a day before, such as "+18.0 GiB since yesterday";
 * null when there is no such scan or it barely changed. */
export function changeWords(item: Item): string | null {
  if (!item.change) return null;
  if (item.change.was === null) return "not listed yesterday";
  const change = signedSize(item.private - item.change.was);
  return change && `${change} since yesterday`;
}

/** Whether the page offers the item for cleaning: nothing uses it and it isn't kept. */
export const offered = (item: Item) => item.verdict.is === "can_be_deleted" || item.verdict.is === "check_first";

/** The view's sentence when it shows nothing, such as "Nothing can be deleted right now."; a view
 * not named says `EMPTY_ELSE`. */
const EMPTY: Partial<Record<View, string>> = {
  can_be_deleted: "Nothing can be deleted right now.",
  check_first: "Nothing to check first right now.",
  unused: "Nothing unused right now.",
  temporary: "No temporary item is free to clean right now.",
  written_recently: "Nothing is held back only by a recent write.",
  in_use: "Nothing is in use or kept.",
};
const EMPTY_ELSE = "Nothing here right now.";

/** The views that mix verdicts, whose rows each say theirs. */
const MIXED: View[] = ["unused", "temporary"];

/** The items Trubbish recognized, in one view at a time, each with its size and why. What the
 * view offers for cleaning has a checkbox; checked rows stay checked in every view, and the header
 * counts those the view leaves out. What's in use or kept follows, with no checkbox. A row opens to
 * each check's result and Keep or Stop keeping. Clean asks Prompting Time to confirm the checked
 * items; while they go, the summary shows the clean, and each item's row leaves once it's gone.
 * Paths show from `home`, the home folder. */
export function Items(props: { store: PageStore; items: Item[]; home?: string }) {
  const view = () => VIEWS.find((view) => view.value === props.store.state.itemView) ?? VIEWS[0];
  const cleaning = () => props.store.state.cleaning;
  const running = () => cleaning() !== null && cleaning()!.finished_at === null;
  const here = (item: Item) => !gone(cleaning(), item.id);
  const shown = () => props.items.filter((item) => view().shows(item) && here(item));
  const offers = () => shown().filter(offered);
  const busy = () => shown().filter((item) => !offered(item));
  const options = () => VIEWS.map((view) => ({ value: view.value, label: `${view.label} · ${props.items.filter((item) => view.shows(item) && here(item)).length}` }));
  const chosenItems = () => props.items.filter((item) => props.store.selected().has(item.id));
  /** The checked items, then the folders checked in items' trees that aren't items themselves,
   * then the old files checked, each counted by what cleaning them frees. */
  const chosen = () => [...chosenItems(), ...props.store.selectedFolders().filter((node) => !props.items.some((item) => item.id === node.path)), ...props.store.selectedOldFiles()];
  /** The checked items in the list's order, largest first, then the checked folders. */
  const clean = () => props.store.clean(chosen().map((one) => ("id" in one ? one.id : one.path)));
  const count = () => props.store.selected().size;
  const empty = () => EMPTY[view().value] ?? EMPTY_ELSE;
  const things = (n: number) => `${n} ${n === 1 ? "item" : "items"}`;
  /** Such as "2 items · frees 170 GiB · 1 in use or kept, 2.0 GiB": "frees" only for what the view
   * offers, since what's in use or kept won't be freed. */
  const status = () => {
    if (shown().length === 0) {
      const held = props.items.filter((item) => !offered(item) && here(item));
      return view().value === "in_use" || held.length === 0 ? empty() : `${empty()} ${size(freesTogether(held))} is in use or kept; In use or kept says why.`;
    }
    const words: string[] = [];
    if (offers().length > 0) words.push(`${things(offers().length)} · frees ${size(freesTogether(offers()))}`);
    if (busy().length > 0) {
      const recent = busy().filter((item) => item.written_recently).length;
      const kind = recent === busy().length ? "written recently" : recent > 0 ? "in use, kept, or written recently" : "in use or kept";
      words.push(`${offers().length > 0 ? busy().length : things(busy().length)} ${kind}, ${size(freesTogether(busy()))}`);
    }
    return words.join(" · ");
  };
  // The Show filter alone, so the list's header keeps Clean on its line however narrow.
  const toolbar = () => <Select label="Show" value={view().value} options={options()} onChange={(event) => props.store.setItemView(event.currentTarget.value as View)} />;
  return (
    <section class="t-items" aria-label="Items">
      <p class="t-quiet" role="status">
        {status()}
      </p>
      <Show when={count() > MAX_CLEAN}>
        <p class="t-quiet">Select at most {MAX_CLEAN} items to clean at once.</p>
      </Show>
      <Show when={shown().some((item) => item.id.startsWith("docker:"))}>
        <p class="t-quiet">
          Docker's items live in Docker's own disk image (OrbStack's or Docker Desktop's on a Mac): removing one frees space inside the image, and macOS gets it back only when the image shrinks.
        </p>
      </Show>
      <Show
        when={offers().length > 0}
        fallback={
          <div class="t-items-toolbar">
            {toolbar()}
            <Show when={count() > 0}>
              <span class="t-quiet">
                {things(count())} selected · frees {size(freesTogether(chosen()))}
              </span>
              <Button variant="primary" disabled={running() || count() > MAX_CLEAN || props.store.state.action?.state === "running"} onClick={clean}>
                {running() ? "Cleaning…" : `Clean ${things(count())}`}
              </Button>
            </Show>
          </div>
        }
      >
        <SelectableList
          label="Items to clean"
          items={offers()}
          itemId={(item) => item.id}
          rowLabel={(item) => item.name}
          selected={props.store.selected()}
          onSelectedChange={props.store.setSelected}
          total={`frees ${size(freesTogether(chosen()))}`}
          actionLabel={running() ? "Cleaning…" : `Clean ${things(count())}`}
          actionDisabled={running() || count() > MAX_CLEAN || props.store.state.action?.state === "running"}
          // In the list's order, largest first.
          onAction={clean}
          current={props.store.state.current ?? undefined}
          empty={empty()}
          toolbar={toolbar()}
        >
          {(item) => <Row store={props.store} item={item} home={props.home} chip={MIXED.includes(view().value)} />}
        </SelectableList>
      </Show>
      <Show when={busy().length > 0}>
        <section class="t-busy" aria-label="In use or kept">
          <h2>In use or kept · not offered for cleaning</h2>
          <ul>
            <For each={busy()} keyed={(item: Item) => item.id}>
              {(item) => (
                <li class="t-row" data-key={item().id} aria-current={props.store.state.current === item().id ? "true" : undefined}>
                  <Row store={props.store} item={item()} home={props.home} />
                </li>
              )}
            </For>
          </ul>
        </section>
      </Show>
    </section>
  );
}

/** An item's row: its path from `home`, cut in the middle so its last folders show, the whole
 * path on hover; its size; and its kind and why. A row offered for cleaning says why it can go,
 * with its verdict as a `chip` in a view that mixes verdicts; one in use or kept says why not. */
function Row(props: { store: PageStore; item: Item; home?: string; chip?: boolean }) {
  const open = () => props.store.state.openItem === props.item.id;
  const [why, setWhy] = createSignal("");
  const reason = () => (offered(props.item) && !checkFirstRecent(props.item) ? props.item.why : verdictWords(props.item));
  return (
    <div class="t-item" title={props.item.name} data-suggested={props.store.state.highlighted.includes(props.item.id) ? "" : undefined}>
      <ListRow
        icon={<span class="t-file" />}
        title={middleTruncate(fromHome(props.item.name, props.home))}
        trailing={
          <>
            <Show when={props.chip}>
              <span class="t-chip" data-verdict={props.item.verdict.is}>
                {chipWords(props.item)}
              </span>
            </Show>
            <span class="t-size">{size(props.item.private)}</span>
          </>
        }
        meta={[props.item.label, changeWords(props.item), reason()].filter(Boolean).join(" · ")}
        aria-expanded={open() ? "true" : "false"}
        onClick={() => props.store.openItem(open() ? null : props.item.id)}
      />
      <Show when={props.item.old_files}>
        {(old) => <OldFilesOption store={props.store} id={props.item.id} old={old()} whole={props.item.private} hours={props.item.written_recently?.hours ?? 24} />}
      </Show>
      <Show when={open()}>
        <div class="t-detail">
          <ul aria-label="Checks">
            <For each={props.item.checks}>
              {(check) => (
                <li>
                  <strong>{check.in_use ? "In use" : "Unused"}</strong> · {check.says}
                </li>
              )}
            </For>
          </ul>
          <ItemTree store={props.store} item={props.item} />
          <Show
            when={props.item.verdict.is === "kept"}
            fallback={
              <form
                class="t-keep"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (why().trim()) props.store.keep(props.item.id, why().trim());
                }}
              >
                <TextField label="Why keep it" placeholder="such as: another session works here" value={why()} onInput={(event) => setWhy(event.currentTarget.value)} />
                <Button type="submit" disabled={!why().trim()}>
                  Keep
                </Button>
              </form>
            }
          >
            <Button onClick={() => props.store.unkeep(props.item.id)}>Stop keeping</Button>
          </Show>
        </div>
      </Show>
    </div>
  );
}
