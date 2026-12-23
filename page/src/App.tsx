import { flush, Show } from "solid-js";
import { Chat } from "./Chat";
import { DiskMap } from "./DiskMap";
import { Held } from "./Held";
import { Items } from "./Items";
import { LastScan } from "./LastScan";
import { Scanning } from "./Scanning";
import { Sizes } from "./Sizes";
import type { ViewResponse } from "./api.gen";
import type { PageStore } from "./store";
import { Summary } from "./Summary";

/** Trubbish's page: the summary, a scan under way (its map so far and its log), the disk map, the items Trubbish recognized by view, what Prompting
 * Time holds on its cloud instance, then what uses the disk folder by folder; and beside them the chat with Trubbish's agent. While a scan runs
 * again, the last scan's view folds to one line under the scan's. */
/** Whether a scan runs with one from before to show. */
const rescanning = (view: ViewResponse) => view.scanning_since !== null && view.scan !== null;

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
    <div class="t-layout">
      <main class="t-page" ref={(element: HTMLElement) => (page = element)}>
        <Show when={props.store.state.loadError}>
          {(error) => (
            <p class="t-error" role="alert">
              {error()}
            </p>
          )}
        </Show>
        <Show when={props.store.state.view} fallback={<p class="t-quiet">Reading Trubbish's newest scan…</p>}>
          {(view) => (
            <>
              <Summary store={props.store} view={view()} rescanning={rescanning(view())} />
              <Show when={view().scanning_since !== null && props.store.state.scanProgress}>{(progress) => <Scanning store={props.store} progress={progress()} />}</Show>
              <Show when={view().scan}>
                {(scan) => {
                  const whole = () => (
                    <>
                      <DiskMap scan={scan()} current={props.store.state.current} cleaning={props.store.state.cleaning} onSelect={find} />
                      <Items store={props.store} items={scan().items} />
                      <Held store={props.store} />
                      <Sizes store={props.store} roots={scan().roots} smallest={scan().smallest} />
                    </>
                  );
                  return (
                    <Show when={rescanning(view())} fallback={whole()}>
                      <LastScan store={props.store} view={view()}>
                        {whole()}
                      </LastScan>
                    </Show>
                  );
                }}
              </Show>
            </>
          )}
        </Show>
      </main>
      <Chat store={props.store} />
    </div>
  );
}
