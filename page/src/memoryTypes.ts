// What the `memory` action prints, written by hand until `src/page_types.rs` generates it into
// api.gen.ts; keep the two the same.

/** macOS's memory pressure (`kern.memorystatus_vm_pressure_level`). */
export type MemoryPressure = "normal" | "warning" | "critical";

/** What started a group's processes. */
export type MemoryKind = "app" | "agent" | "build" | "server" | "docker" | "system" | "other";

export type MemoryVerdict = { is: "can_be_stopped" | "check_first" | "never"; reasons: string[] };

export type MemoryProcess = { pid: number; name: string; footprint: number; cpu_percent: number };

/** Processes that go together, such as an agent session's CLI and everything under it. */
export type MemoryGroup = {
  /** Stable while the group runs: its kind, leading PID, and that PID's start time. */
  id: string;
  kind: MemoryKind;
  label: string;
  /** Where it works, such as `~/repos/app`; null for an app. */
  where: string | null;
  /** Bytes of memory its processes hold (phys_footprint), what Activity Monitor shows. */
  footprint: number;
  cpu_percent: number;
  /** Seconds since it last used CPU. */
  idle_seconds: number;
  /** How long it has used at least 80% of a core in every sample, as the running sampler saw it;
   * 0 when not busy. */
  busy_seconds: number;
  processes: MemoryProcess[];
  verdict: MemoryVerdict;
  /** stop: SIGTERM, then SIGKILL after 10 s; quit: ask the app to quit. */
  how: "stop" | "quit";
};

/** One sample of the last 24 h. */
export type MemoryHistoryLine = {
  /** Seconds since 1970. */
  at: number;
  pressure: MemoryPressure;
  used: number;
  swap_used: number;
  /** The Mac's CPU then, 0–100 of all its cores; null when the sample didn't know it, as the first
   * after sleep, where the CPU chart leaves a gap. */
  cpu_percent: number | null;
  /** The largest group then; null when none was recorded. */
  top: { label: string; footprint: number } | null;
};

export type MemoryStoppingGroup = {
  id: string;
  name: string;
  /** Its footprint when Matt confirmed, what stopping it frees. */
  footprint: number;
  how: "stop" | "quit";
  state: "waiting" | "working" | "stopped" | "failed" | "skipped";
  /** Why it failed or was skipped. */
  says: string | null;
};

/** A stop under way, or the last one, as a clean's progress is. */
export type MemoryStopping = {
  /** RFC 3339. */
  started_at: string;
  /** None while it runs. */
  finished_at: string | null;
  by_agent: boolean;
  problem: string | null;
  items: MemoryStoppingGroup[];
};

export type MemoryResponse = {
  format: 1;
  /** Seconds since 1970. */
  sampled_at: number;
  pressure: MemoryPressure;
  total: number;
  used: number;
  compressed: number;
  swap_used: number;
  swap_total: number;
  /** The Mac's CPU since the sample before, 0–100 of all its cores; 0 while not `cpu_known`. */
  cpu_percent: number;
  /** False on the sampler's first sample, after a gap such as sleep, or where the counters can't
   * be read. */
  cpu_known: boolean;
  /** The Mac's cores; 0 where the counters can't be read. */
  cores: number;
  /** Largest first. */
  groups: MemoryGroup[];
  /** The last 24 h, oldest first. */
  history: MemoryHistoryLine[];
  stopping: MemoryStopping | null;
};
