import "solid-ditto/styles.css";
import "solid-ditto/themes/prompting-time.css";
import "./app.css";
import { onSettled } from "solid-js";
import { render } from "@solidjs/web";
import { parentLink } from "solid-ditto/plugin-page";
import { App } from "./App";
import { createPageStore } from "./store";

render(() => {
  const store = createPageStore(parentLink());
  onSettled(() => {
    store.ready();
    return store.dispose;
  });
  return <App store={store} />;
}, document.getElementById("root")!);
