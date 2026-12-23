import { For, Show } from "solid-js";
import { FolderIcon, FolderOpenIcon, ListRow } from "solid-ditto";
import type { Node } from "./api.gen";
import { size } from "./format";
import type { PageStore } from "./store";

const count = new Intl.NumberFormat();

/** What a row says under its name: its own size, what deleting it would free, beside its size on
 * disk, which differ where APFS clones share blocks; or that Trubbish couldn't read it, or
 * measured it only so deep. Not "frees": most folders here aren't offered for cleaning. */
export function meta(node: Node): string {
  if (node.unreadable) return "Not readable";
  const files = node.kind === "folder" ? ` · ${count.format(node.files)} ${node.files === 1 ? "file" : "files"}` : "";
  const short = node.measured_short ? "Not fully measured · at least " : "";
  return `${short}${size(node.private)} of its own · ${size(node.blocks)} on disk${files}`;
}

/** The scan's roots and what's in them, largest first. A folder opens to show its items, then one
 * row for the smaller items counted in it but not listed. */
export function Sizes(props: { store: PageStore; roots: Node[]; smallest: number }) {
  return (
    <section class="t-sizes" aria-label="What uses the disk">
      <h2>What uses the disk, folder by folder</h2>
      <ul>
        <For each={props.roots} keyed={(root: Node) => root.name}>{(root) => <Row store={props.store} node={root()} path={root().name} root smallest={props.smallest} />}</For>
      </ul>
    </section>
  );
}

function Row(props: { store: PageStore; node: Node; path: string; root?: boolean; smallest: number }) {
  const opens = () => props.node.children.length > 0;
  const open = () => opens() && props.store.isOpen(props.path, props.root ?? false);
  const rest = () => {
    const listed = props.node.children.reduce((sum, child) => ({ private: sum.private + child.private, blocks: sum.blocks + child.blocks }), { private: 0, blocks: 0 });
    return { private: props.node.private - listed.private, blocks: props.node.blocks - listed.blocks };
  };
  return (
    <li class="t-row" data-key={props.path}>
      <ListRow
        selected={props.store.state.current === props.path}
        icon={props.node.kind === "folder" ? open() ? <FolderOpenIcon /> : <FolderIcon /> : <span class="t-file" />}
        title={props.node.name}
        meta={meta(props.node)}
        aria-expanded={opens() ? (open() ? "true" : "false") : undefined}
        onClick={() => {
          if (opens()) props.store.toggle(props.path, props.root ?? false);
        }}
      />
      <Show when={open()}>
        <ul>
          <For each={props.node.children} keyed={(child: Node) => child.name}>{(child) => <Row store={props.store} node={child()} path={`${props.path}/${child().name}`} smallest={props.smallest} />}</For>
          <Show when={rest().blocks > 0 || rest().private > 0}>
            <li class="t-row t-rest">
              <p class="t-quiet">
                Smaller items, each under {size(props.smallest)}: {size(rest().private)} of their own · {size(rest().blocks)} on disk
              </p>
            </li>
          </Show>
        </ul>
      </Show>
    </li>
  );
}
