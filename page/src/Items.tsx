import { createSignal, For, Show } from "solid-js";
import { Button, ListRow, Tabs, TextField } from "solid-ditto";
import type { Item, Verdict } from "./api.gen";
import { signedSize, size } from "./format";
import type { PageStore, View } from "./store";

/** The views: filters over the one list of items, so an item can be in several. In use or kept
 * shows what the other views leave out, such as a worktree with unpushed commits, with why. */
export const VIEWS: { value: View; label: string; shows: (item: Item) => boolean }[] = [
  { value: "can_be_deleted", label: "Can be deleted", shows: (item) => item.verdict.is === "can_be_deleted" },
  { value: "check_first", label: "Check first", shows: (item) => item.verdict.is === "check_first" },
  { value: "unused", label: "Unused", shows: (item) => item.verdict.is === "can_be_deleted" || item.verdict.is === "check_first" },
  { value: "temporary", label: "Temporary", shows: (item) => item.temporary },
  { value: "in_use", label: "In use or kept", shows: (item) => item.verdict.is === "in_use" || item.verdict.is === "kept" },
];

/** The verdict in words, with why: such as "In use: cargo (process 41) works in it". */
export function verdictWords(item: Item): string {
  const verdict: Verdict = item.verdict;
  switch (verdict.is) {
    case "can_be_deleted":
      return `Can be deleted: nothing uses it; ${item.why}`;
    case "check_first":
      return `Check first: nothing uses it; ${item.why}`;
    case "in_use":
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

/** The items Trubbish recognized, in one view at a time, each with its verdict and why. A row opens
 * to each check's result and Keep or Stop keeping. */
export function Items(props: { store: PageStore; items: Item[] }) {
  const view = () => VIEWS.find((view) => view.value === props.store.state.itemView) ?? VIEWS[0];
  const shown = () => props.items.filter(view().shows);
  const tabs = () =>
    VIEWS.map((view) => ({ value: view.value, label: `${view.label} · ${props.items.filter(view.shows).length}` }));
  return (
    <section class="t-items" aria-label="Items">
      <Tabs label="Views" tabs={tabs()} value={view().value} onChange={(value) => props.store.setItemView(value as View)}>
        <p class="t-quiet" role="status">
          {shown().length === 0 ? `No item is ${view().label.toLowerCase()}.` : `${shown().length} ${shown().length === 1 ? "item" : "items"} · frees ${size(freesTogether(shown()))}`}
        </p>
        <Show when={shown().some((item) => item.id.startsWith("docker:"))}>
          <p class="t-quiet">
            Docker's items live in Docker's own disk image (OrbStack's or Docker Desktop's on a Mac): removing one frees space inside the image, and macOS gets it back only when the image shrinks.
          </p>
        </Show>
        <ul>
          <For each={shown()} keyed={(item: Item) => item.id}>
            {(item) => <Row store={props.store} item={item()} />}
          </For>
        </ul>
      </Tabs>
    </section>
  );
}

function Row(props: { store: PageStore; item: Item }) {
  const open = () => props.store.state.openItem === props.item.id;
  const [why, setWhy] = createSignal("");
  return (
    <li class="t-row">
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
    </li>
  );
}
