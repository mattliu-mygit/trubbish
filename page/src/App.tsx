import { Show } from "solid-js";
import { Sizes } from "./Sizes";
import type { PageStore } from "./store";
import { Summary } from "./Summary";

/** Trubbish's page: the summary, then what uses the disk from the newest scan. */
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
            <Show when={view().scan}>{(scan) => <Sizes store={props.store} roots={scan().roots} smallest={scan().smallest} />}</Show>
          </>
        )}
      </Show>
    </main>
  );
}
