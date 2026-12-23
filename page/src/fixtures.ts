import type { Node, Scan, ViewResponse } from "./api.gen";

export const MIB = 2 ** 20;
export const GIB = 2 ** 30;

export function node(name: string, privateBytes: number, blocks: number, children: Node[] = [], extra: Partial<Node> = {}): Node {
  return { name, kind: children.length > 0 ? "folder" : "file", private: privateBytes, blocks, files: 1, modified: 1_766_000_000, unreadable: false, children, ...extra };
}

export const notReadable = (name: string): Node => node(name, 0, 0, [], { kind: "folder", unreadable: true, files: 0 });

/** A home folder with a build output folder, a pnpm node_modules of clones, a folder macOS keeps
 * from Trubbish, and small files; and a temporary folder. */
export const home = node(
  "/home/me",
  2_150 * MIB,
  2_450 * MIB,
  [
    node("repos", 2_082 * MIB, 2_380 * MIB, [
      node("app", 2_082 * MIB, 2_380 * MIB, [
        node("target", 2 * GIB, 2 * GIB, [node("build.bin", 2 * GIB, 2 * GIB)], { files: 1_200 }),
        node("node_modules", 34.5 * MIB, 332 * MIB, [], { kind: "folder", files: 16_216 }),
      ]),
    ]),
    notReadable("Pictures"),
  ],
  { files: 20_000 },
);

export const temporary = node("/private/tmp", 500 * MIB, 500 * MIB, [node("worktree", 500 * MIB, 500 * MIB, [], { kind: "folder" })]);

export function scanOf(roots: Node[], extra: Partial<Scan> = {}): Scan {
  return {
    format: 1,
    started_at: "2026-12-23T09:54:37Z",
    finished_at: "2026-12-23T09:56:24Z",
    space: { total: 926 * GIB, free: 358 * GIB },
    smallest: 100 * MIB,
    roots,
    items: [],
    problems: [],
    ...extra,
  };
}

export function viewOf(scan: Scan | null, extra: Partial<ViewResponse> = {}): ViewResponse {
  return { format: 1, scan, running: true, scanning_since: null, ...extra };
}
