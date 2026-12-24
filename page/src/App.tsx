import { flush, Show } from "solid-js";
import { Button, Tabs } from "solid-ditto";
import { SplitPane } from "solid-ditto/chat";
import { Chat } from "./Chat";
import { DiskMap } from "./DiskMap";
import { Held } from "./Held";
import { History } from "./History";
import { Items } from "./Items";
import { busyNow, Memory, strained } from "./Memory";
import { Sizes } from "./Sizes";
import { gone, type PageStore, type Tab } from "./store";
import { Now, Summary } from "./Summary";

/** The chat's share of the page's width before Matt resizes it: the chat is the main view. */
export const CHAT_SHARE = 0.6;
/** The narrowest the chat and the page beside it get, in pixels. */
export const NARROWEST = 360;

/** The chat's width before Matt resizes it, for a page `width` pixels wide: `CHAT_SHARE` of it,
 * leaving the page beside it at least `NARROWEST`. */
export function chatWidth(width: number): number {
  return Math.max(NARROWEST, Math.min(Math.round(width * CHAT_SHARE), width - NARROWEST));
}

/** The left column's tabs; the chat beside them is the same for both. */
const TABS: { value: Tab; label: string }[] = [
  { value: "disk", label: "Disk" },
  { value: "memory", label: "Memory" },
];

/** Trubbish's page: the chat with Trubbish's agent as the main view, and beside it what happens on
 * the disk, calm: free space, the disk map, what runs now and the last few things a clean did; then
 * All items, the list Trubbish recognized with what Prompting Time holds and what uses the disk
 * folder by folder, and the last 30 days, each closed until opened. While a scan runs again, the
 * last scan's map and list stay, so its items can still be picked and cleaned. A Memory tab beside
 * Disk shows what uses memory the same calm way (Memory.tsx), with a dot while memory pressure is
 * a warning or critical, or else while a group has held a full core for 15 minutes. */

export function App(props: { store: PageStore }) {
  let page: HTMLElement | undefined;

  /** Shows the row of the tile picked: an item's in the items, a folder's in the size list. */
  const find = (id: string) => {
    const item = props.store.state.view?.scan?.items.find((item) => item.id === id);
    if (!item && !id.startsWith("/")) return; // Everything else has no row.
    props.store.point(id, item);
    // Draw the view or the opened folders now, so the row is there to scroll to.
    flush();
    const row = [...(page?.querySelectorAll("[data-key]") ?? [])].find((element) => element.getAttribute("data-key") === id);
    row?.scrollIntoView({ block: "center", behavior: "smooth" });
  };

  return (
    // The chat beside the page, in view while the page scrolls; Matt drags its border to widen
    // it, and the width stays for the next visit.
    <SplitPane
      class="t-layout"
      side="end"
      pane={<Chat store={props.store} />}
      storageKey="trubbish.chat.width.v2"
      defaultSize={chatWidth(globalThis.innerWidth || 1024)}
      minSize={NARROWEST}
      maxSize={2400}
      mainMinSize={NARROWEST}
      label="Resize the chat"
    >
      <main class="t-page" ref={(element: HTMLElement) => (page = element)}>
        <Tabs
          class={strained(props.store.state.memory?.pressure) ? "t-tabs t-tabs-warn" : busyNow(props.store.state.memory) ? "t-tabs t-tabs-busy" : "t-tabs"}
          label="What Trubbish shows"
          tabs={TABS}
          value={props.store.state.tab}
          onChange={(tab) => props.store.setTab(tab as Tab)}
        >
          <Show when={props.store.state.tab === "disk"} fallback={<Memory store={props.store} />}>
            <Show when={props.store.state.loadError}>
              {(error) => (
                <div class="t-load-error">
                  <p class="t-error" role="alert">
                    {error()}
                  </p>
                  <Button onClick={() => props.store.reload()}>Try again</Button>
                </div>
              )}
            </Show>
            <Show
              when={props.store.state.view}
              fallback={
                <Show when={!props.store.state.loadError}>
                  <p class="t-quiet">Reading Trubbish's newest scan…</p>
                </Show>
              }
            >
              {(view) => (
                <>
                  <Summary store={props.store} view={view()} />
                  <Show when={view().scan}>
                    {(scan) => <DiskMap scan={scan()} current={props.store.state.current} cleaning={props.store.state.cleaning} justFreed={props.store.state.justFreed} onSelect={find} />}
                  </Show>
                  <Now store={props.store} view={view()} />
                  <Show when={view().scan}>
                    {(scan) => (
                      <details class="t-more" open={props.store.state.listOpen} onToggle={(event) => props.store.showList(event.currentTarget.open)}>
                        <summary>All items ({scan().items.filter((item) => !gone(props.store.state.cleaning, item.id)).length})</summary>
                        <div class="t-more-body">
                          <Items store={props.store} items={scan().items} home={scan().roots[0]?.name} />
                          <Held store={props.store} />
                          <Sizes store={props.store} roots={scan().roots} smallest={scan().smallest} />
                        </div>
                      </details>
                    )}
                  </Show>
                  <Show when={view().history.length >= 2}>
                    <details class="t-more">
                      <summary>Last 30 days</summary>
                      <div class="t-more-body">
                        <History history={view().history} />
                      </div>
                    </details>
                  </Show>
                </>
              )}
            </Show>
          </Show>
        </Tabs>
      </main>
    </SplitPane>
  );
}
