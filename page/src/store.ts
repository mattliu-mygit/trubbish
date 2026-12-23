import { createSignal, createStore } from "solid-js";
import { CallError, connectHost, type HostLink } from "solid-ditto/plugin-page";
import type { CleanProgressResponse, Cleaning, Item, ViewResponse } from "./api.gen";
import { offered, VIEWS } from "./Items";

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
  /** The item or folder a disk map tile pointed to, marked in the lists: an item's ID, or a
   * folder's path in the size list; or null. */
  current: string | null;
  /** The clean under way, or the last one until its summary is dismissed; null when none. */
  cleaning: Cleaning | null;
}

/** The most items one clean takes: Prompting Time passes a page's call at most 64 arguments. */
export const MAX_CLEAN = 64;

/** Whether the item left the disk in this clean, so its row leaves the list. */
export const gone = (cleaning: Cleaning | null, id: string) =>
  cleaning?.items.some((item) => item.id === id && (item.state === "deleted" || item.state === "trashed")) ?? false;

export type PageStore = ReturnType<typeof createPageStore>;

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

/**
 * The page's state, read from Trubbish through Prompting Time with page protocol 2: `view`, which
 * prints the newest scan, when the page is ready and whenever files in Trubbish's state folder
 * change, such as a new scan or one starting. Prompting Time runs a page's calls at once, so two
 * reads can answer in either order; an answer older than one already shown is dropped.
 */
export function createPageStore(link: HostLink) {
  const [state, setState] = createStore<PageState>({ view: null, loadError: null, open: {}, action: null, itemView: "can_be_deleted", openItem: null, current: null, cleaning: null });
  // The checked items' IDs. The page keeps them, not the list, so they stay checked in every view.
  const [selected, setSelected] = createSignal<ReadonlySet<string>>(new Set());
  let started = 0;
  let shown = 0;
  let cleaningStarted = 0;
  let cleaningShown = 0;

  /** Reads what changed: only the clean's progress when that is all, so a clean's frequent
   * progress doesn't read the whole scan again each time. */
  const host = connectHost(link, {
    changed: (files) => {
      const cleanOnly = files !== null && files.length > 0 && files.every((file) => file.startsWith("clean/"));
      if (!cleanOnly) read();
      if (files === null || files.some((file) => file.startsWith("clean/"))) readCleaning();
    },
  });

  function readCleaning() {
    const number = ++cleaningStarted;
    (host.call("clean-progress") as Promise<CleanProgressResponse>).then(
      ({ cleaning }) => {
        if (number < cleaningShown) return;
        cleaningShown = number;
        setState((s) => {
          s.cleaning = cleaning;
        });
        // An item this clean removed leaves the selection; the rest stay selected.
        const kept = [...selected()].filter((id) => !gone(cleaning, id));
        if (kept.length < selected().size) setSelected(new Set(kept));
      },
      (error) =>
        setState((s) => {
          s.loadError = message(error);
        }),
    );
  }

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
        // An item the newest scan no longer offers, gone or now in use, can't stay selected.
        const still = new Set((view.scan?.items ?? []).filter(offered).map((item) => item.id));
        const kept = [...selected()].filter((id) => still.has(id));
        if (kept.length < selected().size) setSelected(new Set(kept));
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
    /** The checked items' IDs, across every view. */
    selected,
    setSelected: (ids: Set<string>) => setSelected(ids),
    /**
     * Marks what a disk map tile stands for in the lists: an item's row, switching to its verdict's
     * view when the one shown leaves it out, or a folder in the size list, opening the folders
     * above it.
     */
    point: (id: string, item: Item | undefined) =>
      setState((s) => {
        s.current = id;
        if (item) {
          if (!VIEWS.find((view) => view.value === s.itemView)?.shows(item)) s.itemView = item.verdict.is === "kept" ? "in_use" : item.verdict.is;
          return;
        }
        for (let at = id.indexOf("/", 1); at > 0; at = id.indexOf("/", at + 1)) s.open[id.slice(0, at)] = true;
      }),
    /** Puts the item on the Keep list; its row reads Kept once Trubbish's files change. The reason
     * goes as one `--why=<text>` argument, so one starting with a dash isn't read as an option. */
    keep: (id: string, why: string) => act("Keeping it…", () => host.call("keep", [id, `--why=${why}`])),
    unkeep: (id: string) => act("Taking it off the Keep list…", () => host.call("unkeep", [id])),
    /** Asks Prompting Time to confirm cleaning `ids`, which it shows, then hands to Trubbish. A
     * cancelled confirmation leaves everything as it was. */
    clean: (ids: string[]) =>
      act("Asking Prompting Time to confirm…", async () => {
        try {
          await host.call("clean", ids);
        } catch (error) {
          if (error instanceof CallError && error.failure.stage === "cancelled") return;
          throw error;
        }
        readCleaning();
      }),
    /** Asks the clean to stop once the item it's on is done. */
    stopClean: () => act("Stopping once this item is done…", () => host.call("clean-stop").then(readCleaning)),
    /** Clears a finished clean's summary. */
    dismissClean: () => act("Dismissing…", () => host.call("clean-dismiss").then(readCleaning)),
    /** Asks the running Trubbish to scan now; the new scan shows once its file is written. */
    scanNow: () => act("Asking Trubbish to scan…", () => host.call("scan-now")),
    /** Asks Prompting Time to start Trubbish, which scans as it starts. */
    start: () => act("Starting Trubbish…", () => host.start()),
    /** Tells Prompting Time the page listens; it then sends the theme. */
    ready: () => {
      host.ready();
      read();
      readCleaning();
    },
    dispose: () => host.close(),
  };
}
