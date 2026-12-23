import { Show } from "solid-js";
import { Items } from "./Items";
import { Sizes } from "./Sizes";
import type { PageStore } from "./store";
import { Summary } from "./Summary";

/** Trubbish's page: the summary, the items Trubbish recognized by view, then what uses the disk. */
export function App(props: { store: PageStore }) {
  return (
    <main class="t-page">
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
            <Summary store={props.store} view={view()} />
            <Show when={view().scan}>
              {(scan) => (
                <>
                  <Items store={props.store} items={scan().items} />
                  <Sizes store={props.store} roots={scan().roots} smallest={scan().smallest} />
                </>
              )}
            </Show>
          </>
        )}
      </Show>
    </main>
  );
}
