import { createStore } from "solid-js";
import { connectHost, type HostLink } from "solid-ditto/plugin-page";
import type { ViewResponse } from "./api.gen";

/** The views of the items, filters over one list (Items.tsx). */
export type View = "can_be_deleted" | "check_first" | "unused" | "temporary" | "in_use";

export interface PageState {
  /** The newest scan and whether Trubbish runs, or null until first read. */
  view: ViewResponse | null;
  /** Why the last read failed, or null. */
  loadError: string | null;
  /** The folders shown open, by path; each root starts open. */
  open: Record<string, boolean>;
  /** What became of the last Scan now, Start, Keep, or Stop keeping, or null. */
  action: { state: "running" | "failed"; words: string } | null;
  /** The view of the items shown. */
  itemView: View;
  /** The item whose checks show, by ID, or null. */
  openItem: string | null;
}

export type PageStore = ReturnType<typeof createPageStore>;

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

/**
 * The page's state, read from Trubbish through Prompting Time with page protocol 2: `view`, which
 * prints the newest scan, when the page is ready and whenever files in Trubbish's state folder
 * change, such as a new scan or one starting. Prompting Time runs a page's calls at once, so two
 * reads can answer in either order; an answer older than one already shown is dropped.
 */
export function createPageStore(link: HostLink) {
  const [state, setState] = createStore<PageState>({ view: null, loadError: null, open: {}, action: null, itemView: "can_be_deleted", openItem: null });
  let started = 0;
  let shown = 0;

  const host = connectHost(link, { changed: () => read() });

  function read() {
    const number = ++started;
    (host.call("view") as Promise<ViewResponse>).then(
      (view) => {
        if (number < shown) return;
        shown = number;
        setState((s) => {
          s.view = view;
          s.loadError = null;
        });
      },
      (error) =>
        setState((s) => {
          s.loadError = message(error);
        }),
    );
  }

  /** Runs `step`, showing it as running and then its failure, if any. */
  async function act(words: string, step: () => Promise<unknown>) {
    setState((s) => {
      s.action = { state: "running", words };
    });
    try {
      await step();
      setState((s) => {
        s.action = null;
      });
    } catch (error) {
      setState((s) => {
        s.action = { state: "failed", words: message(error) };
      });
    }
    read();
  }

  return {
    state,
    /** Whether the folder at `path` shows what's in it; `root` folders start open. */
    isOpen: (path: string, root: boolean) => state.open[path] ?? root,
    toggle: (path: string, root: boolean) => {
      const next = !(state.open[path] ?? root);
      setState((s) => {
        s.open[path] = next;
      });
    },
    setItemView: (view: View) =>
      setState((s) => {
        s.itemView = view;
      }),
    openItem: (id: string | null) =>
      setState((s) => {
        s.openItem = id;
      }),
    /** Puts the item on the Keep list; its row reads Kept once Trubbish's files change. The reason
     * goes as one `--why=<text>` argument, so one starting with a dash isn't read as an option. */
    keep: (id: string, why: string) => act("Keeping it…", () => host.call("keep", [id, `--why=${why}`])),
    unkeep: (id: string) => act("Taking it off the Keep list…", () => host.call("unkeep", [id])),
    /** Asks the running Trubbish to scan now; the new scan shows once its file is written. */
    scanNow: () => act("Asking Trubbish to scan…", () => host.call("scan-now")),
    /** Asks Prompting Time to start Trubbish, which scans as it starts. */
    start: () => act("Starting Trubbish…", () => host.start()),
    /** Tells Prompting Time the page listens; it then sends the theme. */
    ready: () => {
      host.ready();
      read();
    },
    dispose: () => host.close(),
  };
}
