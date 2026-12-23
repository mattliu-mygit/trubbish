import { flush, Show } from "solid-js";
import { Button } from "solid-ditto";
import { SplitPane } from "solid-ditto/chat";
import { Chat } from "./Chat";
import { DiskMap } from "./DiskMap";
import { Held } from "./Held";
import { Items } from "./Items";
import { Sizes } from "./Sizes";
import type { PageStore } from "./store";
import { Summary } from "./Summary";

/** Trubbish's page: the summary (with a scan or a clean under way), the disk map, the items Trubbish recognized by view, what Prompting Time
 * holds on its cloud instance, then what uses the disk folder by folder; and beside them the chat with Trubbish's agent. While a scan runs again,
 * the last scan's map and list stay, so its items can still be picked and cleaned. */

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
    <SplitPane class="t-layout" side="end" pane={<Chat store={props.store} />} storageKey="trubbish.chat.width" defaultSize={384} minSize={288} maxSize={720} mainMinSize={480} label="Resize the chat">
      <main class="t-page" ref={(element: HTMLElement) => (page = element)}>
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
                {(scan) => (
                  <>
                    <DiskMap scan={scan()} current={props.store.state.current} cleaning={props.store.state.cleaning} onSelect={find} />
                    <Items store={props.store} items={scan().items} home={scan().roots[0]?.name} />
                    <Held store={props.store} />
                    <Sizes store={props.store} roots={scan().roots} smallest={scan().smallest} />
                  </>
                )}
              </Show>
            </>
          )}
        </Show>
      </main>
    </SplitPane>
  );
}
