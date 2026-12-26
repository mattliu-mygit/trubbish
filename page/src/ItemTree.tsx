import { For, onSettled, Show } from "solid-js";
import { FolderIcon, FolderOpenIcon, ListRow } from "solid-ditto";
import type { Item, TreeNode } from "./api.gen";
import { ago, size } from "./format";
import { checkFirstRecent, chipWords } from "./verdict";
import { OldFilesOption } from "./OldFiles";
import type { PageStore } from "./store";

/** Whether a clean takes `node` on its own: it has a verdict, and nothing uses it. */
const offeredNode = (node: TreeNode) => node.verdict?.is === "can_be_deleted" || node.verdict?.is === "check_first";

/** The folders in `tree` a clean takes on its own, at any depth. */
export function offeredNodes(tree: TreeNode): TreeNode[] {
  return tree.children.flatMap((child) => [...(offeredNode(child) ? [child] : []), ...offeredNodes(child)]);
}

/** The folders in `tree` whose old files a clean offers to take, at any depth. */
export function oldFilesNodes(tree: TreeNode): TreeNode[] {
  return tree.children.flatMap((child) => [...(child.old_files ? [child] : []), ...oldFilesNodes(child)]);
}

/** Why a folder isn't offered, such as "written 11 h ago; …", or what cleaning one a recent write
 * makes Check first costs; null when it is offered freely, or has no verdict. */
function why(node: TreeNode): string | null {
  const verdict = node.verdict;
  if (checkFirstRecent(node)) return "something may still be building here; cleaning means the next build starts from scratch";
  if (verdict?.is === "in_use") return verdict.reasons.join("; ");
  if (verdict?.is === "kept") return verdict.why;
  return null;
}

/** What's in an item, at any depth, read with `item-tree` as its row opens: each folder and file
 * with its size and last write, and each folder a clean takes on its own with its verdict and,
 * when nothing uses it, a checkbox. A folder in one checked goes with it, so it shows checked. */
export function ItemTree(props: { store: PageStore; item: Item }) {
  onSettled(() => props.store.readTree(props.item.id));
  const tree = () => props.store.state.trees[props.item.id];
  return (
    <section class="t-tree" aria-label="What's in it">
      <Show when={tree()} fallback={<p class="t-quiet">Reading what's in it…</p>}>
        {(read) => (
          <>
            <Show when={read().whole_only}>{(words) => <p class="t-quiet">{words()}</p>}</Show>
            <Show when={read().tree && read().tree!.children.length > 0} fallback={<p class="t-quiet">Nothing in it is listed on its own.</p>}>
              <ul>
                <For each={read().tree!.children} keyed={(node: TreeNode) => node.path}>
                  {(node) => <TreeRow store={props.store} node={node()} item={props.item.id} />}
                </For>
              </ul>
            </Show>
          </>
        )}
      </Show>
    </section>
  );
}

function TreeRow(props: { store: PageStore; node: TreeNode; item: string }) {
  const key = () => `tree:${props.node.path}`;
  const opens = () => props.node.children.length > 0;
  const open = () => opens() && props.store.isOpen(key(), false);
  /** The checked folder or item that holds this one, which takes it with it; null when none. */
  const holder = () => {
    const chosen = props.store.selected();
    for (let at = props.node.path.lastIndexOf("/"); at > 0; at = props.node.path.lastIndexOf("/", at - 1)) {
      const above = props.node.path.slice(0, at);
      if (chosen.has(above)) return above;
      if (above === props.item) break;
    }
    return null;
  };
  const checked = () => props.store.selected().has(props.node.path) || holder() !== null;
  const toggle = () => {
    const next = new Set(props.store.selected());
    if (next.has(props.node.path)) next.delete(props.node.path);
    else {
      next.add(props.node.path);
      // What it holds goes with it, and its box can't be unchecked while held, so it leaves the selection.
      for (const path of next) if (path.startsWith(`${props.node.path}/`)) next.delete(path);
    }
    props.store.setSelected(next);
  };
  const meta = () =>
    [
      `${size(props.node.blocks)} on disk`,
      props.node.kind === "folder" ? `${props.node.files.toLocaleString("en-US")} ${props.node.files === 1 ? "file" : "files"}` : null,
      props.node.modified > 0 ? `written ${ago(props.node.modified)}` : null,
      why(props.node),
    ]
      .filter(Boolean)
      .join(" · ");
  return (
    <li class="t-row t-tree-row" data-key={props.node.path}>
      <div class="t-tree-line">
        <Show when={offeredNode(props.node)} fallback={<span class="t-tree-box" />}>
          <input
            type="checkbox"
            class="t-tree-box"
            aria-label={`Select ${props.node.path}`}
            checked={checked()}
            disabled={holder() !== null}
            title={holder() ? `Goes with ${holder()}` : undefined}
            onChange={toggle}
          />
        </Show>
        <ListRow
          icon={props.node.kind === "folder" ? open() ? <FolderOpenIcon /> : <FolderIcon /> : <span class="t-file" />}
          title={props.node.name}
          trailing={
            <>
              <Show when={props.node.verdict}>
                {(verdict) => (
                  <span class="t-chip" data-verdict={verdict().is}>
                    {chipWords({ verdict: verdict(), written_recently: props.node.written_recently })}
                  </span>
                )}
              </Show>
              <span class="t-size">{size(props.node.private)}</span>
            </>
          }
          meta={meta()}
          aria-expanded={opens() ? (open() ? "true" : "false") : undefined}
          onClick={() => {
            if (opens()) props.store.toggle(key(), false);
          }}
        />
      </div>
      <Show when={props.node.old_files}>
        {(old) => <OldFilesOption store={props.store} id={props.node.path} old={old()} whole={props.node.private} hours={props.node.written_recently?.hours ?? 24} />}
      </Show>
      <Show when={open()}>
        <ul>
          <For each={props.node.children} keyed={(node: TreeNode) => node.path}>
            {(child) => <TreeRow store={props.store} node={child()} item={props.item} />}
          </For>
        </ul>
      </Show>
    </li>
  );
}
