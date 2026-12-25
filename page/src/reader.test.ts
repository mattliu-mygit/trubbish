import { describe, expect, it } from "vitest";
import { createReader } from "./reader";

/** A connection whose calls each wait until `answer` settles them, in order. */
function slowConnection() {
  const calls: { action: string; args: readonly string[]; settle: (value: unknown) => void; fail: (error: unknown) => void }[] = [];
  return {
    calls,
    call: (action: string, args: readonly string[] = []) => new Promise<unknown>((settle, fail) => calls.push({ action, args, settle, fail })),
  };
}

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

describe("createReader", () => {
  it("runs a read asked while the same read runs once more after it, answering every ask in between with that run", async () => {
    const connection = slowConnection();
    const reader = createReader(connection);
    const first = reader.read("chat-read", ["--limit", "80"]);
    await tick();
    const asks = [1, 2, 3].map(() => reader.read("chat-read", ["--limit", "80"]));
    await tick();
    expect(connection.calls).toHaveLength(1);
    connection.calls[0].settle("old");
    expect(await first).toBe("old");
    await tick();
    expect(connection.calls).toHaveLength(2);
    connection.calls[1].settle("new");
    expect(await Promise.all(asks)).toEqual(["new", "new", "new"]);
    // Nothing waits any more: the next ask runs at once.
    void reader.read("chat-read", ["--limit", "80"]);
    await tick();
    expect(connection.calls).toHaveLength(3);
  });

  it("runs reads of other arguments side by side, and runs again after a read that failed", async () => {
    const connection = slowConnection();
    const reader = createReader(connection);
    const newest = reader.read("chat-read", ["--limit", "80"]);
    void reader.read("chat-read", ["--before", "80"]);
    await tick();
    expect(connection.calls.map((call) => call.args.join(" "))).toEqual(["--limit 80", "--before 80"]);
    const again = reader.read("chat-read", ["--limit", "80"]);
    connection.calls[0].fail(new Error("gone"));
    await expect(newest).rejects.toThrow("gone");
    await tick();
    expect(connection.calls).toHaveLength(3);
    connection.calls[2].settle("read");
    expect(await again).toBe("read");
  });
});
