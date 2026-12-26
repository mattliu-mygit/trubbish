import { createSignal, flush, Show } from "solid-js";
import type { JSX } from "@solidjs/web";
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
 * folds them into tabs (`narrow="tabs"`), and the chat gets a tab of its own, Ask, beside Disk and
 * Memory. */
export const STACK_BELOW = 640;

/** The left column's tabs; the chat beside them is the same for both. In a narrow pane, Ask is a
 * third, which shows the chat in the page's place. */
const TABS: { value: Tab; label: string }[] = [
  { value: "disk", label: "Disk" },
  { value: "memory", label: "Memory" },
];
const NARROW_TABS = [...TABS, { value: "ask", label: "Ask" }];

/** Trubbish's page: the chat with Trubbish's agent as the main view, and beside it what happens on
 * the disk, calm: free space, the disk map, what runs now and the last few things a clean did; then
 * All items, the list Trubbish recognized with what Prompting Time holds and what uses the disk
 * folder by folder, and the last 30 days, each closed until opened. While a scan runs again, the
 * last scan's map and list stay, so its items can still be picked and cleaned. A Memory tab beside
 * Disk shows what uses memory the same calm way (Memory.tsx), with a dot while memory pressure is
 * a warning or critical, or else while a group has held a full core for 15 minutes. In a pane too
 * narrow for both (`STACK_BELOW`), the chat has a tab of its own, Ask, beside Disk and Memory, rather
 * than stacking under the whole page, so it stays one tap away however long the page; the chat stays
 * drawn while hidden, so a draft and the thread's place last. Widening keeps the store's `asking` on
 * purpose: narrowing again lands back on Ask. */

export function App(props: { store: PageStore }) {
  let page: HTMLElement | undefined;
  // Whether the split is narrower than STACK_BELOW, as SplitPane measures it and says.
  const [narrow, setNarrow] = createSignal(false);
  const asking = () => narrow() && props.store.state.asking;

  /** Crossing STACK_BELOW moves the split under another parent, which takes the focus from what had
   * it, such as the chat's draft being typed: it gets it back once moved. Narrowing with the focus
   * in the chat opens Ask, so the chat stays shown. */
  const narrowed = (value: boolean) => {
    const focused = document.activeElement;
    if (value && focused?.closest(".t-chat")) props.store.ask();
    setNarrow(value);
    queueMicrotask(() => {
      if (focused instanceof HTMLElement && focused.isConnected && document.activeElement !== focused) focused.focus({ preventScroll: true });
    });
  };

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

  /** Disk · Memory, and in a narrow pane Ask, over `panel`. */
  const tabs = (choices: readonly { value: string; label: string }[], panel: JSX.Element) => (
    <Tabs
      class={strained(props.store.state.memory?.pressure) ? "t-tabs t-tabs-warn" : busyNow(props.store.state.memory) ? "t-tabs t-tabs-busy" : "t-tabs"}
      label="What Trubbish shows"
      tabs={choices}
      value={asking() ? "ask" : props.store.state.tab}
      onChange={(tab) => (tab === "ask" ? props.store.ask() : props.store.setTab(tab as Tab))}
    >
      {panel}
    </Tabs>
  );

  // The Disk or Memory tab's content and the chat, each drawn once: wide and narrow lay the same
  // elements out, so a draft, an opened folder, and the thread's place last across a resize.
  const content = (
    <div class="t-content" ref={(element: HTMLElement) => (page = element)}>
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
    </div>
  );

  // The chat beside the page, in view while the page scrolls; Matt drags its border to widen it,
  // and the width stays for the next visit. Narrow, SplitPane shows one part at a time: the page
  // on Disk or Memory, the chat on Ask, keeping the other drawn.
  const split = (
    <SplitPane
      class="t-layout"
      side="end"
      stackBelow={STACK_BELOW}
      narrow="tabs"
      narrowControls={false}
      paneOpen={asking()}
      onNarrowChange={narrowed}
      pane={<Chat store={props.store} inMain={narrow()} />}
      storageKey="trubbish.chat.width.v2"
      defaultSize={chatWidth(globalThis.innerWidth || 1024)}
      minSize={NARROWEST}
      maxSize={2400}
      mainMinSize={NARROWEST}
      label="Resize the chat"
    >
      {/* Wide, the tabs head the page's column, and the chat beside them is shared. Narrow, they
          sit over the split (below), so they stay while the chat shows. Each branch wraps the
          content, so moving it never takes the element its parent replaces. */}
      {narrow() ? <div class="t-page">{content}</div> : <main class="t-page">{tabs(TABS, content)}</main>}
    </SplitPane>
  );

  return (
    <div class="t-frame">
      {narrow() ? (
        // The page's main landmark holds the tabs and both parts, the chat as a region in it. On
        // Ask the page's own h1 is hidden with the page, so a hidden one keeps the page's outline.
        <main class="t-narrow" data-asking={asking() ? "" : undefined}>
          {tabs(
            NARROW_TABS,
            <>
              <Show when={asking()}>
                <h1 class="t-visually-hidden">Trubbish</h1>
              </Show>
              {split}
            </>,
          )}
        </main>
      ) : (
        <div class="t-wide">{split}</div>
      )}
    </div>
  );
}
