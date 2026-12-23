import { Treemap, type TreemapTile } from "solid-ditto/viz";
import type { Cleaning, Item, Node, Scan } from "./api.gen";
import { busyWords, working } from "./Cleaning";
import { size } from "./format";
import { distinctLabels, type PathTile, pathsByName, showPath } from "./tileNames";

/** A group smaller than this share of the map, holding nothing offered, joins Everything else. */
const SMALL = 0.01;

/** The tile of an item: red when it can be deleted, amber to check first, gray in use or kept. */
function itemTile(item: Item, label: string, value: number): PathTile {
  const [tone, detail] = {
    can_be_deleted: ["danger", "Can be deleted"],
    check_first: ["warning", "Check first"],
    in_use: ["neutral", "In use"],
    kept: ["neutral", "Kept"],
  }[item.verdict.is] as [TreemapTile["tone"], string];
  return { id: item.id, label, value, tone, detail, path: item.id };
}

/**
 * The tiles under the folder or file `node` at `path`, each byte in the innermost item holding it,
 * as the totals count it: an item with no item inside is one tile; a folder with none is one gray
 * tile; anything else splits into its children, an item keeping a tile for what its inner items
 * leave. Labels are paths from `from`, such as `app/target` in `repos`.
 */
function leaves(node: Node, path: string, from: string, items: Map<string, Item>, holds: (path: string) => boolean): PathTile[] {
  const item = items.get(path);
  const label = path.slice(from.length + 1) || path;
  if (!holds(path)) return item ? [itemTile(item, label, node.private)] : [{ id: path, label, value: node.private, path }];
  const inner = node.children.flatMap((child) => leaves(child, `${path}/${child.name}`, from, items, holds));
  if (item) {
    const left = node.private - inner.reduce((sum, tile) => sum + tile.value, 0);
    if (left > 0) inner.push(itemTile(item, label, left));
  }
  return inner;
}

/**
 * The disk map's tiles from the scan: the first root (the home folder) as one group per folder in
 * it, any other root (the temporary folder) as one group, each holding its items and the folders
 * with no item; small groups with nothing offered fold into Everything else. A tile's ID is its
 * item's ID, or a folder's path in the size list. Docker's items stay off the map: their bytes are
 * inside Docker's disk image, which the map already counts in its folder. Labels that repeat, such
 * as `app/target` in two folders, take more of their paths.
 */
export function mapTiles(scan: Scan): PathTile[] {
  const items = new Map(scan.items.map((item) => [item.id, item]));
  const holds = (path: string) => scan.items.some((item) => item.id.startsWith(`${path}/`));
  const groups = scan.roots.flatMap((root, index) =>
    index === 0 ? root.children.map((child) => ({ node: child, path: `${root.name}/${child.name}`, label: child.name })) : [{ node: root, path: root.name, label: root.name }],
  );
  const whole = groups.reduce((sum, group) => sum + group.node.private, 0);
  const tiles: PathTile[] = [];
  let rest = 0;
  for (const group of groups) {
    const children = leaves(group.node, group.path, group.path, items, holds);
    const offers = children.some((tile) => tile.tone === "danger" || tile.tone === "warning");
    if (group.node.private < whole * SMALL && !offers) {
      rest += group.node.private;
      continue;
    }
    const lone = children.length === 1 && children[0].id === group.path;
    tiles.push(lone ? { ...children[0], label: group.label } : { id: `group:${group.path}`, label: group.label, value: group.node.private, children, path: group.path });
  }
  if (rest > 0) tiles.push({ id: "everything-else", label: "Everything else", value: rest });
  return distinctLabels(tiles);
}

/** `tiles` with the tile of the item a clean is on striped with how far it is, such as
 * "Cleaning 41%". */
export function markCleaning(tiles: PathTile[], cleaning: Cleaning | null): PathTile[] {
  const item = working(cleaning);
  if (!item) return tiles;
  const mark = (tile: PathTile): PathTile =>
    tile.id === item.id ? { ...tile, busy: busyWords(item) } : tile.children ? { ...tile, children: tile.children.map(mark) } : tile;
  return tiles.map(mark);
}

/** The disk map: area is what deleting frees, color the verdict. A tile picked calls `onSelect`
 * with its ID, an item's or a folder's path. */
export function DiskMap(props: { scan: Scan; current: string | null; cleaning: Cleaning | null; onSelect: (id: string) => void }) {
  const tiles = () => markCleaning(mapTiles(props.scan), props.cleaning);
  const paths = () => pathsByName(tiles(), size);
  return (
    <section class="t-map" aria-label="Disk map" onMouseOver={showPath(paths)} onFocusIn={showPath(paths)}>
      <Treemap
        label="Disk map: area is what deleting frees"
        tiles={tiles()}
        format={size}
        selected={props.current ?? undefined}
        onSelect={props.onSelect}
        legend={[
          { tone: "danger", label: "Can be deleted" },
          { tone: "warning", label: "Check first" },
          { tone: "neutral", label: "In use or not labeled" },
        ]}
      />
      <p class="t-quiet t-map-hint">Click a tile to find it in the list.</p>
    </section>
  );
}
