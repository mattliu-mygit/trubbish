import { createMemo, Show } from "solid-js";
import { Treemap, type TreemapTile } from "solid-ditto/viz";
import type { Cleaning, Item, Node, Scan } from "./api.gen";
import { busyWords, working } from "./Cleaning";
import { size } from "./format";
import { fromHome } from "./paths";
import { wentIds } from "./store";
import { distinctLabels, type PathTile, pathsByName, showPath } from "./tileNames";

/** A group smaller than this share of the map, holding nothing offered, joins Everything else. */
const SMALL = 0.01;
/** An offered item smaller than this share of the map joins its folder's others of its verdict in
 * one tile, so what can go is large enough to see, read, and click. */
const SMALL_ITEM = 0.005;
/** A gray tile smaller than this share of the map joins its folder's "other". */
const SMALL_GRAY = 0.003;
/** The most tiles the map draws: the largest; the rest join Everything else, or leave their
 * group's rest plain. */
export const MAX_TILES = 30;

const VERDICT: Record<Item["verdict"]["is"], [TreemapTile["tone"], string]> = {
  can_be_deleted: ["danger", "Can be deleted"],
  check_first: ["warning", "Check first"],
  in_use: ["neutral", "In use"],
  kept: ["neutral", "Kept"],
};

/** A map tile, and for a tile that joins several small items, their IDs, largest first. */
export type MapTile = Omit<PathTile, "children"> & { members?: string[]; children?: MapTile[] };

/** The tile of an item: red when it can be deleted, amber to check first, gray in use or kept. */
function itemTile(item: Item, label: string, value: number): MapTile {
  const [tone, detail] = VERDICT[item.verdict.is];
  return { id: item.id, label, value, tone, detail, path: item.id };
}

/** How many folders beneath `nodes` Trubbish couldn't read. */
export function unreadableCount(nodes: Node[]): number {
  return nodes.reduce((count, node) => count + (node.unreadable ? 1 : 0) + unreadableCount(node.children), 0);
}

/** Docker's disk image in the scan: OrbStack's `data.img.raw` or Docker Desktop's `Docker.raw`,
 * the largest if there are several, with what to call it; null when the scan has none. */
export function dockerImage(roots: Node[]): { path: string; name: string; bytes: number } | null {
  let found: { path: string; name: string; bytes: number } | null = null;
  const walk = (node: Node, path: string) => {
    if (node.kind === "file" && ["data.img.raw", "data.img", "Docker.raw"].includes(node.name) && node.private > (found?.bytes ?? 0)) {
      found = { path, name: /orbstack/i.test(path) ? "OrbStack's disk image" : "Docker's disk image", bytes: node.private };
    }
    for (const child of node.children) walk(child, `${path}/${child.name}`);
  };
  for (const root of roots) walk(root, root.name);
  return found;
}

/** The tiles of Docker's disk image: one per Docker item, by its verdict, and the rest of the image
 * gray. An image is a sparse file, so its items can add up to more than it takes; they then share
 * its size in proportion. */
function imageTiles(image: { path: string; name: string }, bytes: number, items: Item[]): MapTile[] {
  const inside = items.reduce((sum, item) => sum + item.private, 0);
  const scale = inside > bytes ? bytes / inside : 1;
  const tiles: MapTile[] = items.map((item) => ({ ...itemTile(item, item.name, item.private * scale), path: undefined }));
  const left = bytes - inside * scale;
  if (left > 0) tiles.push({ id: image.path, label: `rest of ${image.name}`, value: left, path: image.path });
  return tiles;
}

/**
 * The tiles under the folder or file `node` at `path`, each byte in the innermost item holding it,
 * as the totals count it: an item with no item inside is one tile; a folder with none is one gray
 * tile; anything else splits into its children, an item keeping a tile for what its inner items
 * leave. Docker's disk image splits into its items. Labels are paths from `from`, such as
 * `app/target` in `repos`.
 */
function leaves(node: Node, path: string, from: string, items: Map<string, Item>, holds: (path: string) => boolean, image: ((path: string, bytes: number) => MapTile[] | null) | null): MapTile[] {
  const inImage = image?.(path, node.private);
  if (inImage) return inImage;
  const item = items.get(path);
  const label = path.slice(from.length + 1) || path;
  if (!holds(path)) return item ? [itemTile(item, label, node.private)] : [{ id: path, label, value: node.private, path }];
  const inner = node.children.flatMap((child) => leaves(child, `${path}/${child.name}`, from, items, holds, image));
  if (item) {
    const left = node.private - inner.reduce((sum, tile) => sum + tile.value, 0);
    if (left > 0) inner.push(itemTile(item, label, left));
  }
  return inner;
}

/**
 * A folder's tiles with the small ones joined: offered items under `SMALL_ITEM` of the map
 * `whole`, two or more of a verdict, into one tile such as "14 node_modules" or "3 small items";
 * gray tiles under `SMALL_GRAY`, two or more, into "other".
 */
function joinSmall(tiles: MapTile[], whole: number, folder: string): MapTile[] {
  const kept: MapTile[] = [];
  const small = new Map<string, MapTile[]>();
  for (const tile of tiles) {
    const offered = tile.tone === "danger" || tile.tone === "warning";
    const key = offered && tile.value < whole * SMALL_ITEM ? tile.tone! : !offered && !tile.busy && tile.value < whole * SMALL_GRAY ? "neutral" : null;
    if (key) small.set(key, [...(small.get(key) ?? []), tile]);
    else kept.push(tile);
  }
  for (const [tone, joined] of small) {
    if (joined.length < 2) {
      kept.push(...joined);
      continue;
    }
    const value = joined.reduce((sum, tile) => sum + tile.value, 0);
    if (tone === "neutral") {
      kept.push({ id: `other:${folder}`, label: "other", value });
      continue;
    }
    const names = new Set(joined.map((tile) => tile.path?.split("/").at(-1)));
    const name = names.size === 1 && [...names][0] ? [...names][0] : "small items";
    const members = [...joined].sort((a, b) => b.value - a.value).map((tile) => tile.id);
    kept.push({ id: `small:${tone}:${folder}`, label: `${joined.length} ${name}`, value, tone: tone as TreemapTile["tone"], detail: joined[0].detail, members });
  }
  return kept;
}

/**
 * The disk map's tiles from the scan: the first root (the home folder) as one group per folder in
 * it, any other root (the temporary folder) as one group, each holding its items and the folders
 * with no item; small groups with nothing offered fold into Everything else, and small tiles in a
 * group join (`joinSmall`). A tile's ID is its item's ID, or a folder's path in the size list.
 * Docker's items show inside Docker's disk image, which holds their bytes; with no image in the
 * scan, as on a Linux host, they stay off the map. Labels that repeat, such as `app/target` in two
 * folders, take more of their paths.
 */
export function mapTiles(scan: Scan): MapTile[] {
  const items = new Map(scan.items.map((item) => [item.id, item]));
  const docker = scan.items.filter((item) => item.id.startsWith("docker:"));
  const found = docker.length > 0 ? dockerImage(scan.roots) : null;
  const image = found && ((path: string, bytes: number) => (path === found.path ? imageTiles(found, bytes, docker) : null));
  // Every folder above an item or Docker's disk image, so `holds` is one lookup rather than a pass
  // over every item for every folder the map walks.
  const above = new Set<string>();
  for (const path of [...scan.items.map((item) => item.id), ...(found ? [found.path] : [])]) {
    for (let at = path.lastIndexOf("/"); at > 0 && !above.has(path.slice(0, at)); at = path.lastIndexOf("/", at - 1)) above.add(path.slice(0, at));
  }
  const holds = (path: string) => above.has(path);
  const groups = scan.roots.flatMap((root, index) =>
    index === 0 ? root.children.map((child) => ({ node: child, path: `${root.name}/${child.name}`, label: child.name })) : [{ node: root, path: root.name, label: root.name }],
  );
  const whole = groups.reduce((sum, group) => sum + group.node.private, 0);
  const tiles: MapTile[] = [];
  let rest = 0;
  for (const group of groups) {
    const children = joinSmall(leaves(group.node, group.path, group.path, items, holds, image), whole, group.path);
    const offers = children.some((tile) => tile.tone === "danger" || tile.tone === "warning");
    if (group.node.private < whole * SMALL && !offers) {
      rest += group.node.private;
      continue;
    }
    const lone = children.length === 1 && children[0].id === group.path;
    tiles.push(lone ? { ...children[0], label: group.label } : { id: `group:${group.path}`, label: group.label, value: group.node.private, children, path: group.path });
  }
  if (rest > 0) tiles.push({ id: "everything-else", label: "Everything else", value: rest });
  return distinctLabels(tiles) as MapTile[];
}

/** `tiles` with the tile of the item a clean is on, or the tile that joins it with others, or the
 * item a folder it cleans is in, striped with how far it is, such as "Deleting… 41%". */
export function markCleaning(tiles: MapTile[], cleaning: Cleaning | null): MapTile[] {
  const item = working(cleaning);
  if (!item) return tiles;
  const holds = (tile: MapTile) => tile.id === item.id || tile.members?.includes(item.id) || (!tile.children && tile.path !== undefined && item.id.startsWith(`${tile.path}/`));
  const mark = (tile: MapTile): MapTile => (holds(tile) ? { ...tile, busy: busyWords(item) } : tile.children ? { ...tile, children: tile.children.map(mark) } : tile);
  return tiles.map(mark);
}

/** `tiles` with the tile of each item in `freed`, which a clean just removed, green and saying
 * what it freed, such as "freed 150 GiB", until the map drops it. */
export function markFreed(tiles: MapTile[], freed: readonly string[], cleaning: Cleaning | null): MapTile[] {
  if (freed.length === 0) return tiles;
  const mark = (tile: MapTile): MapTile => {
    if (tile.children) return { ...tile, children: tile.children.map(mark) };
    const item = freed.includes(tile.id) ? cleaning?.items.find((one) => one.id === tile.id) : undefined;
    return item ? { ...tile, tone: "success", detail: `freed ${size(item.private)}`, busy: undefined } : tile;
  };
  return tiles.map(mark);
}

/** The scan without what `ids` names, items or folders a clean removed: their items leave the
 * list, and their sizes leave every folder above them, as Trubbish's own update of the newest scan
 * does once the clean ends. An ID the tree doesn't hold, such as a Docker item's, only leaves the
 * items. */
export function withoutRemoved(scan: Scan, ids: readonly string[]): Scan {
  if (ids.length === 0) return scan;
  const removed = new Set(ids);
  const holds = (path: string) => ids.some((id) => id.startsWith(`${path}/`));
  const prune = (node: Node, path: string): Node => {
    let less = 0;
    let lessBlocks = 0;
    const children: Node[] = [];
    for (const child of node.children) {
      const at = `${path}/${child.name}`;
      if (removed.has(at)) {
        less += child.private;
        lessBlocks += child.blocks;
        continue;
      }
      const kept = holds(at) ? prune(child, at) : child;
      less += child.private - kept.private;
      lessBlocks += child.blocks - kept.blocks;
      children.push(kept);
    }
    if (children.length === node.children.length && less === 0) return node;
    return { ...node, private: Math.max(0, node.private - less), blocks: Math.max(0, node.blocks - lessBlocks), children };
  };
  return {
    ...scan,
    roots: scan.roots.filter((root) => !removed.has(root.name)).map((root) => (holds(root.name) ? prune(root, root.name) : root)),
    items: scan.items.filter((item) => !removed.has(item.id)),
  };
}

/**
 * The largest `max` tiles of `tiles`, and any striped or green one, which a clean is on or just
 * did: a top-level tile left out joins Everything else; a group keeps the tiles of its that stay,
 * the rest of it plain, or joins Everything else when none does.
 */
export function largest(tiles: MapTile[], max = MAX_TILES): MapTile[] {
  const leaves = tiles.flatMap((tile) => tile.children ?? [tile]).filter((tile) => tile.id !== "everything-else");
  if (leaves.length <= max) return tiles;
  const kept = new Set([...leaves].sort((a, b) => b.value - a.value).slice(0, max).map((tile) => tile.id));
  for (const tile of leaves) if (tile.busy || tile.tone === "success") kept.add(tile.id);
  const shown: MapTile[] = [];
  let rest = 0;
  for (const tile of tiles) {
    if (tile.id === "everything-else") rest += tile.value;
    else if (!tile.children) kept.has(tile.id) ? shown.push(tile) : (rest += tile.value);
    else {
      const children = tile.children.filter((child) => kept.has(child.id));
      if (children.length > 0) shown.push({ ...tile, children });
      else rest += tile.value;
    }
  }
  if (rest > 0) shown.push({ id: "everything-else", label: "Everything else", value: rest });
  return shown;
}

/** Every tile, groups' children included. */
const allTiles = (tiles: MapTile[]) => tiles.flatMap((tile) => [tile, ...(tile.children ?? [])]);

/** The disk map: area is what deleting frees, color the verdict, its largest `MAX_TILES` tiles.
 * While a clean runs, the item it's on is striped, and each item it removes shows green with what
 * it freed for a moment (`justFreed`), then leaves the map, which lays out again. A tile picked
 * calls `onSelect` with its ID, an item's or a folder's path; a tile of small items with the
 * largest of them. Hovering or focusing a tile names its whole path, or the items it joins, and
 * says a click finds it in the list. Under the key, how many folders Trubbish couldn't read. */
export function DiskMap(props: { scan: Scan; current: string | null; cleaning: Cleaning | null; justFreed: readonly string[]; onSelect: (id: string) => void }) {
  // Memos, since the map, its key, its selection, and its hover all read them.
  const tiles = createMemo(() => {
    const removed = wentIds(props.cleaning).filter((id) => !props.justFreed.includes(id));
    return largest(markFreed(markCleaning(mapTiles(withoutRemoved(props.scan, removed)), props.cleaning), props.justFreed, props.cleaning));
  });
  const home = () => props.scan.roots[0]?.name;
  const tips = () => {
    const find = "Click to find it in the list.";
    const named = (tile: MapTile): MapTile => {
      if (tile.children) return { ...tile, children: tile.children.map(named) };
      if (tile.members) {
        const names = tile.members.map((id) => fromHome(props.scan.items.find((item) => item.id === id)?.name ?? id, home()));
        const shown = names.length > 6 ? [...names.slice(0, 5), `and ${names.length - 5} more`] : names;
        return { ...tile, path: `${shown.join("\n")}\nClick to find the largest in the list.` };
      }
      return tile.path ? { ...tile, path: `${fromHome(tile.path, home())}\n${find}` } : tile;
    };
    return pathsByName(tiles().map(named), size);
  };
  const current = () => {
    const id = props.current;
    return id === null ? undefined : (allTiles(tiles()).find((tile) => tile.members?.includes(id))?.id ?? id);
  };
  const select = (id: string) => props.onSelect(allTiles(tiles()).find((tile) => tile.id === id)?.members?.[0] ?? id);
  const unreadable = createMemo(() => unreadableCount(props.scan.roots));
  return (
    <section class="t-map" aria-label="Disk map" onMouseOver={showPath(tips)} onFocusIn={showPath(tips)}>
      <Treemap
        label="Disk map: area is what deleting frees"
        tiles={tiles()}
        height={220}
        format={size}
        selected={current()}
        onSelect={select}
        legend={[
          { tone: "danger", label: "Can be deleted" },
          { tone: "warning", label: "Check first" },
          { tone: "neutral", label: "In use, kept, or not recognized" },
        ]}
      />
      <Show when={unreadable() > 0}>
        <details class="t-quiet t-unreadable">
          <summary>
            {unreadable() === 1 ? "1 folder is" : `${unreadable()} folders are`} Not readable, so their sizes are left out. <span class="t-why">Why?</span>
          </summary>
          <p>macOS keeps them from apps without Full Disk Access. To measure them, turn on Prompting Time in System Settings → Privacy & Security → Full Disk Access.</p>
        </details>
      </Show>
    </section>
  );
}
