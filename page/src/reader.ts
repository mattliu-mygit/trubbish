import type { HostConnection } from "solid-ditto/plugin-page";

// Ditto 0.18.0 brings this as `createReader` in solid-ditto/plugin-page, with the same contract;
// this copy goes once the page takes it.

export interface Reader {
  /**
   * Runs the read action `action` with `args`, as connection.call does, but at most once at a
   * time for the same action and arguments: asked while that read runs, as when `changed` notices
   * come faster than the read answers, it runs once more after the running one ends, and every ask
   * in the meantime gets that next run's answer. So ten notices during one read cost two reads,
   * not ten, and the last answer reflects every change.
   */
  read(action: string, args?: readonly string[]): Promise<unknown>;
}

/** Reads through `connection` without piling up identical reads (Reader.read). For read actions
 * only: an action that changes something goes through connection.call each time. */
export function createReader(connection: Pick<HostConnection, "call">): Reader {
  /** Each read running, by action and arguments, and the run waiting for it, if any. */
  const reads = new Map<string, { running: Promise<unknown>; next: Promise<unknown> | null }>();
  return {
    read(action, args = []) {
      const key = JSON.stringify([action, ...args]);
      const entry = reads.get(key);
      if (entry) return (entry.next ??= entry.running.then(run, run));
      const running = run();
      reads.set(key, { running, next: null });
      return running;

      /** Calls the action; once it ends, the run that waited, if any, becomes the running one. */
      function run(): Promise<unknown> {
        const call = Promise.resolve().then(() => connection.call(action, args));
        const settle = () => {
          const now = reads.get(key);
          if (now?.next) reads.set(key, { running: now.next, next: null });
          else reads.delete(key);
        };
        call.then(settle, settle);
        return call;
      }
    },
  };
}
