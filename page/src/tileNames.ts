import type { TreemapTile } from "solid-ditto/viz";

/** A map tile with the whole path of the folder or item it stands for, such as
 * `~/repos/app/target`; tiles that stand for no one path, such as "other", have none. */
export type PathTile = Omit<TreemapTile, "children"> & { path?: string; children?: PathTile[] };

const tail = (path: string, segments: number) => path.split("/").slice(-segments).join("/");
const depth = (label: string) => label.split("/").length;

/**
 * `tiles` with no two tiles that have paths sharing a label: each of those takes one more
 * folder of its path at a time, so a lone `target` stays `target` and two become
 * `app/target` and `busy/target`, until the labels differ or are whole paths.
 */
export function distinctLabels(tiles: PathTile[]): PathTile[] {
  const all = tiles.flatMap((tile) => [tile, ...(tile.children ?? [])]);
  const labels = new Map<PathTile, string>(all.map((tile) => [tile, tile.label]));
  for (;;) {
    const seen = new Map<string, number>();
    for (const label of labels.values()) seen.set(label, (seen.get(label) ?? 0) + 1);
    let changed = false;
    for (const tile of all) {
      const label = labels.get(tile)!;
      if (!tile.path || (seen.get(label) ?? 0) < 2 || label === tile.path) continue;
      const longer = tail(tile.path, depth(label) + 1);
      if (longer !== label) {
        labels.set(tile, longer);
        changed = true;
      }
    }
    if (!changed) break;
  }
  const relabel = (tile: PathTile): PathTile => ({ ...tile, label: labels.get(tile)!, ...(tile.children && { children: tile.children.map(relabel) }) });
  return tiles.map(relabel);
}

/** Each tile's or group's accessible name, as the treemap writes it, to its whole path. */
export function pathsByName(tiles: PathTile[], format: (value: number) => string): Map<string, string> {
  const names = new Map<string, string>();
  for (const tile of tiles.flatMap((tile) => [tile, ...(tile.children ?? [])])) {
    if (!tile.path) continue;
    // A tile's name starts with its label and meta line as drawn ("app/target 150 GiB · Can be
    // deleted"), then the detail the meta line leaves out while busy; a group's is "label, size".
    const meta = [format(tile.value), tile.busy ?? tile.detail].filter(Boolean).join(" · ");
    const name = tile.children ? `${tile.label}, ${format(tile.value)}` : [`${tile.label} ${meta}`, tile.busy ? tile.detail : undefined].filter(Boolean).join(", ");
    names.set(name, tile.path);
  }
  return names;
}

/** Gives the tile or group under the pointer or focus its whole path as its tooltip and
 * description, for the map's `onMouseOver` and `onFocusIn`. */
export function showPath(paths: () => Map<string, string>) {
  return (event: Event) => {
    const element = (event.target as Element | null)?.closest?.(".dt-tile, .dt-treemap-group");
    const path = element && paths().get(element.getAttribute("aria-label") ?? "");
    if (element && path) element.setAttribute("title", path);
  };
}
