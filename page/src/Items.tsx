import { createSignal, For, Show } from "solid-js";
import { Button, ListRow, Select, SelectableList, TextField } from "solid-ditto";
import type { Item, Verdict } from "./api.gen";
import { CleaningRow } from "./Cleaning";
import { shortTime, signedSize, size } from "./format";
import { gone, MAX_CLEAN, type PageStore, type View } from "./store";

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

/** The verdict in words, with why: such as "In use: cargo (process 41) works in it", or for an item
 * only a recent write holds back, "Written recently, offered after 8:30 PM: written 10 h ago; …". */
export function verdictWords(item: Item): string {
  const verdict: Verdict = item.verdict;
  switch (verdict.is) {
    case "can_be_deleted":
      return `Can be deleted: nothing uses it; ${item.why}`;
    case "check_first":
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

/** What deleting all of `items` would free: an item inside another of them, such as a worktree's
 * `target/`, is already in that one's size, so it isn't added again. */
export function freesTogether(items: Item[]): number {
  const paths = new Set(items.map((item) => item.id));
  const inAnother = (id: string) => {
    for (let at = id.lastIndexOf("/"); at > 0; at = id.lastIndexOf("/", at - 1)) {
      if (paths.has(id.slice(0, at))) return true;
    }
    return false;
  };
  return items.reduce((sum, item) => (inAnother(item.id) ? sum : sum + item.private), 0);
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

/** The items Trubbish recognized, in one view at a time, each with its verdict and why. What the
 * view offers for cleaning has a checkbox; checked rows stay checked in every view, and the header
 * counts those the view leaves out. What's in use or kept follows, with no checkbox. A row opens to
 * each check's result and Keep or Stop keeping. Clean asks Prompting Time to confirm the checked
 * items; while they go, the clean's row leads the list, and each item's row leaves once it's gone. */
export function Items(props: { store: PageStore; items: Item[] }) {
  const view = () => VIEWS.find((view) => view.value === props.store.state.itemView) ?? VIEWS[0];
  const cleaning = () => props.store.state.cleaning;
  const running = () => cleaning() !== null && cleaning()!.finished_at === null;
  const shown = () => props.items.filter((item) => view().shows(item) && !gone(cleaning(), item.id));
  const busy = () => shown().filter((item) => !offered(item));
  const options = () => VIEWS.map((view) => ({ value: view.value, label: `${view.label} · ${props.items.filter(view.shows).length}` }));
  const chosen = () => props.items.filter((item) => props.store.selected().has(item.id));
  const count = () => props.store.selected().size;
  return (
    <section class="t-items" aria-label="Items">
      <Show when={cleaning()}>{(cleaning) => <CleaningRow store={props.store} cleaning={cleaning()} />}</Show>
      <p class="t-quiet" role="status">
        {shown().length === 0 ? `No item is ${view().label.toLowerCase()}.` : `${shown().length} ${shown().length === 1 ? "item" : "items"} · frees ${size(freesTogether(shown()))}`}
      </p>
      <Show when={shown().some((item) => item.id.startsWith("docker:"))}>
        <p class="t-quiet">
          Docker's items live in Docker's own disk image (OrbStack's or Docker Desktop's on a Mac): removing one frees space inside the image, and macOS gets it back only when the image shrinks.
        </p>
      </Show>
      <SelectableList
        label="Items to clean"
        items={shown().filter(offered)}
        itemId={(item) => item.id}
        rowLabel={(item) => item.name}
        selected={props.store.selected()}
        onSelectedChange={props.store.setSelected}
        total={`frees ${size(freesTogether(chosen()))}`}
        actionLabel={running() ? "Cleaning…" : `Clean ${count()} ${count() === 1 ? "item" : "items"}`}
        actionDisabled={running() || count() > MAX_CLEAN || props.store.state.action?.state === "running"}
        // In the list's order, largest first.
        onAction={() => props.store.clean(props.items.filter((item) => props.store.selected().has(item.id)).map((item) => item.id))}
        current={props.store.state.current ?? undefined}
        empty={`Nothing ${view().label.toLowerCase()} can be cleaned.`}
        toolbar={
          <>
            <Select label="Show" value={view().value} options={options()} onChange={(event) => props.store.setItemView(event.currentTarget.value as View)} />
            <Show when={count() > MAX_CLEAN}>
              <span class="t-quiet">Select at most {MAX_CLEAN} items to clean at once.</span>
            </Show>
          </>
        }
      >
        {(item) => <Row store={props.store} item={item} />}
      </SelectableList>
      <Show when={busy().length > 0}>
        <section class="t-busy" aria-label="In use or kept">
          <h2>In use or kept · not offered for cleaning</h2>
          <ul>
            <For each={busy()} keyed={(item: Item) => item.id}>
              {(item) => (
                <li class="t-row" data-key={item().id} aria-current={props.store.state.current === item().id ? "true" : undefined}>
                  <Row store={props.store} item={item()} />
                </li>
              )}
            </For>
          </ul>
        </section>
      </Show>
    </section>
  );
}

function Row(props: { store: PageStore; item: Item }) {
  const open = () => props.store.state.openItem === props.item.id;
  const [why, setWhy] = createSignal("");
  return (
    <div class="t-item" data-suggested={props.store.state.highlighted.includes(props.item.id) ? "" : undefined}>
      <ListRow
        icon={<span class="t-file" />}
        title={props.item.name}
        meta={[props.item.label, `frees ${size(props.item.private)}`, changeWords(props.item), verdictWords(props.item)].filter(Boolean).join(" · ")}
        aria-expanded={open() ? "true" : "false"}
        onClick={() => props.store.openItem(open() ? null : props.item.id)}
      />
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
                <TextField label="Why keep it" value={why()} onInput={(event) => setWhy(event.currentTarget.value)} />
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
