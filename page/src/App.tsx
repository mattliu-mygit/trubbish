import { createSignal, flush, onSettled, Show } from "solid-js";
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

/** Below this width, in pixels, the page and the chat don't fit side by side: Ditto's SplitPane
 * would stack the chat under the whole page, so the chat gets a tab of its own instead. */
export const STACK_BELOW = 640;

/** The left column's tabs; the chat beside them is the same for both. In a narrow pane, Ask is a
 * third, which shows the chat in the page's place. */
const TABS: { value: Tab; label: string }[] = [
  { value: "disk", label: "Disk" },
  { value: "memory", label: "Memory" },
];
const NARROW_TABS = [...TABS, { value: "ask", label: "Ask" }];

/** Whether the element `observe` takes is narrower than `STACK_BELOW`, measured as SplitPane
 * measures itself (its `clientWidth`, again on each resize), so the two agree on when the page is
 * narrow. Unmeasured, as before the first layout, it isn't narrow. Widening keeps the store's
 * `asking` on purpose: narrowing again lands back on Ask, so the chat stays one tap away. */
function createNarrow() {
  const [width, setWidth] = createSignal(0);
  let element: HTMLElement | undefined;
  onSettled(() => {
    if (!element || typeof ResizeObserver === "undefined") return;
    const measured = element;
    setWidth(measured.clientWidth);
    const observer = new ResizeObserver(() => setWidth(measured.clientWidth));
    observer.observe(measured);
    return () => observer.disconnect();
  });
  return { narrow: () => width() > 0 && width() < STACK_BELOW, observe: (shown: HTMLElement) => (element = shown) };
}

/** Trubbish's page: the chat with Trubbish's agent as the main view, and beside it what happens on
 * the disk, calm: free space, the disk map, what runs now and the last few things a clean did; then
 * All items, the list Trubbish recognized with what Prompting Time holds and what uses the disk
 * folder by folder, and the last 30 days, each closed until opened. While a scan runs again, the
 * last scan's map and list stay, so its items can still be picked and cleaned. A Memory tab beside
 * Disk shows what uses memory the same calm way (Memory.tsx), with a dot while memory pressure is
 * a warning or critical, or else while a group has held a full core for 15 minutes. In a pane too
 * narrow for both (`STACK_BELOW`), the chat has a tab of its own, Ask, beside Disk and Memory, rather
 * than stacking under the whole page, so it stays one tap away however long the page; the chat stays
 * drawn while hidden, so a draft and the thread's place last. */

export function App(props: { store: PageStore }) {
  let page: HTMLElement | undefined;
  const { narrow, observe } = createNarrow();
  const asking = () => narrow() && props.store.state.asking;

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
    // it, and the width stays for the next visit. In a narrow pane, the chat shows on the Ask tab
    // alone (t-asking), and on Disk or Memory not at all (t-paging).
    <div class="t-frame" ref={observe}>
      <SplitPane
        class={narrow() ? (asking() ? "t-layout t-asking" : "t-layout t-paging") : "t-layout"}
        side="end"
        stackBelow={STACK_BELOW}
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
            tabs={narrow() ? NARROW_TABS : TABS}
            value={asking() ? "ask" : props.store.state.tab}
            onChange={(tab) => (tab === "ask" ? props.store.ask() : props.store.setTab(tab as Tab))}
          >
            <Show when={!asking()}>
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
            </Show>
          </Tabs>
        </main>
      </SplitPane>
    </div>
  );
}
