import type { Item, Node, Scan, ViewResponse } from "./api.gen";
import type { MemoryGroup, MemoryResponse } from "./memoryTypes";

export const MIB = 2 ** 20;
export const GIB = 2 ** 30;

export function node(name: string, privateBytes: number, blocks: number, children: Node[] = [], extra: Partial<Node> = {}): Node {
  return { name, kind: children.length > 0 ? "folder" : "file", private: privateBytes, blocks, files: 1, modified: 1_766_000_000, unreadable: false, measured_short: false, children, ...extra };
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
  return { format: 1, scan, totals: null, history: [], running: true, scanning_since: null, agent_view: null, ...extra };
}

export function item(id: string, extra: Partial<Item> = {}): Item {
  return {
    id,
    name: id,
    kind: "cargo-target",
    label: "Rust build output",
    private: 2 * GIB,
    blocks: 2 * GIB,
    modified: 1_766_000_000,
    temporary: true,
    why: "cargo build makes it again",
    verdict: { is: "can_be_deleted" },
    checks: [
      { check: "processes", in_use: false, says: "no process works in it or holds a file in it" },
      { check: "recent_writes", in_use: false, says: "last written 5 days ago" },
    ],
    change: null,
    ...extra,
  };
}

/** Build output nothing uses, build output cargo works in, a worktree with nothing in use, a kept
 * worktree, and a Docker volume a container left. */
export const items: Item[] = [
  item("/home/me/repos/app/target", { private: 150 * GIB, blocks: 150 * GIB }),
  item("/home/me/repos/busy/target", {
    verdict: { is: "in_use", reasons: ["cargo (process 41) works in its project"] },
  }),
  item("/home/me/repos/app-merged", {
    kind: "git-worktree",
    label: "Git worktree",
    private: 3 * GIB,
    temporary: false,
    why: "a checkout holds notes and files git doesn't track",
    verdict: { is: "check_first" },
  }),
  item("/private/tmp/review", {
    kind: "git-worktree",
    label: "Git worktree",
    temporary: false,
    why: "a checkout holds notes and files git doesn't track",
    verdict: { is: "kept", why: "another session reviews here" },
  }),
  item(`docker:volume:${"a".repeat(64)}`, {
    name: "Docker volume aaaa",
    kind: "docker-volume-unnamed",
    label: "Docker volume, unnamed",
    private: 20 * GIB,
    why: "a container left it behind, and nothing can name it to use it again",
  }),
];

/** A home folder and a temporary folder whose tree holds `items`' paths, for the disk map: build
 * output under repos, a worktree to check first, build output cargo works in, a uv cache, a Library
 * folder with nothing Trubbish recognizes, and a kept worktree in the temporary folder. */
export const mapped = scanOf(
  [
    node("/home/me", 260 * GIB, 300 * GIB, [
      node("repos", 175 * GIB, 200 * GIB, [
        node("app", 150 * GIB, 160 * GIB, [node("target", 150 * GIB, 160 * GIB, [], { kind: "folder" })]),
        node("app-merged", 3 * GIB, 3 * GIB, [], { kind: "folder" }),
        node("busy", 2 * GIB, 2 * GIB, [node("target", 2 * GIB, 2 * GIB, [], { kind: "folder" })]),
        node("notes", 20 * GIB, 20 * GIB, [], { kind: "folder" }),
      ]),
      node("Library", 60 * GIB, 70 * GIB, [node("OrbStack", 46 * GIB, 46 * GIB, [], { kind: "folder" }), node("Caches", 11 * GIB, 11 * GIB, [], { kind: "folder" })]),
      node(".cache", 20 * GIB, 25 * GIB, [node("uv", 20 * GIB, 25 * GIB, [], { kind: "folder" })]),
      node(".zsh_history", 2 * MIB, 2 * MIB),
    ]),
    node("/private/tmp", 2 * GIB, 2 * GIB, [node("review", 2 * GIB, 2 * GIB, [], { kind: "folder" })]),
  ],
  {
    items: [
      item("/home/me/repos/app/target", { private: 150 * GIB, blocks: 160 * GIB }),
      item("/home/me/.cache/uv", { kind: "uv-cache", label: "uv's cache", private: 20 * GIB, why: "uv downloads it again" }),
      item("/home/me/repos/app-merged", {
        kind: "git-worktree",
        label: "Git worktree",
        private: 3 * GIB,
        temporary: false,
        why: "a checkout holds notes and files git doesn't track",
        verdict: { is: "check_first" },
      }),
      item("/home/me/repos/busy/target", { verdict: { is: "in_use", reasons: ["cargo (process 41) works in its project"] } }),
      item("/private/tmp/review", {
        kind: "git-worktree",
        label: "Git worktree",
        temporary: false,
        why: "a checkout holds notes and files git doesn't track",
        verdict: { is: "kept", why: "another session reviews here" },
      }),
    ],
  },
);

/** When the memory fixtures were sampled, seconds since 1970. */
export const AT = 1798050000;

export function memoryGroup(id: string, label: string, footprint: number, is: MemoryGroup["verdict"]["is"], extra: Partial<MemoryGroup> = {}): MemoryGroup {
  return { id, kind: "build", label, where: "~/repos/app", footprint, cpu_percent: 0, idle_seconds: 7200, busy_seconds: 0, processes: [], verdict: { is, reasons: [] }, how: "stop", ...extra };
}

export const cargo = memoryGroup("build:41234:1798040000", "cargo test", 6.5e9, "check_first", { cpu_percent: 180, idle_seconds: 0, verdict: { is: "check_first", reasons: ["using CPU now"] } });
export const vite = memoryGroup("server:5100:1798000000", "vite", 1.2 * GIB, "can_be_stopped", { kind: "server", verdict: { is: "can_be_stopped", reasons: ["idle more than 1 h"] } });
export const devin = memoryGroup("app:900:1797990000", "Devin", 4.5 * GIB, "check_first", { kind: "app", where: null, how: "quit", idle_seconds: 30, verdict: { is: "check_first", reasons: ["an app"] } });
export const kernel = memoryGroup("system:0:0", "macOS", 3 * GIB, "never", { kind: "system", where: null, verdict: { is: "never", reasons: ["the system"] } });

/** A file watcher whose folder was deleted, holding a full core for 42 minutes. */
export const watcher = memoryGroup("other:48211:1798040000", "node watch.js", 180 * MIB, "can_be_stopped", {
  kind: "other",
  where: "~/repos/app-old",
  cpu_percent: 100,
  idle_seconds: 0,
  busy_seconds: 42 * 60,
  verdict: { is: "can_be_stopped", reasons: ["its folder was deleted", "its terminal closed"] },
});

/** The `memory` action's answer: four groups, the Mac's CPU at 31% of 12 cores, and the last 5 h
 * of samples, which went to warning, then critical. */
export function memoryOf(extra: Partial<MemoryResponse> = {}): MemoryResponse {
  const pressures = ["normal", "warning", "warning", "normal", "critical", "normal"] as const;
  return {
    format: 1,
    sampled_at: AT,
    pressure: "warning",
    total: 48 * GIB,
    used: 42e9,
    compressed: 3e9,
    swap_used: 9.6e9,
    swap_total: 10 * GIB,
    cpu_percent: 31,
    cpu_known: true,
    cores: 12,
    groups: [cargo, devin, kernel, vite],
    history: pressures.map((pressure, index) => ({
      at: AT - (pressures.length - 1 - index) * 3600,
      pressure,
      used: (index === 4 ? 46 : 30) * GIB,
      swap_used: 9e9,
      cpu_percent: index === 5 ? 31 : 12,
      top: { label: index === 4 ? "cargo test" : "Devin", footprint: index === 4 ? 6.5e9 : 4.5e9 },
    })),
    stopping: null,
    ...extra,
  };
}
