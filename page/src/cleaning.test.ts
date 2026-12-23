import { describe, expect, it } from "vitest";
import type { Cleaning, CleaningItem } from "./api.gen";
import { removedWords } from "./Cleaning";

const GIB = 2 ** 30;
const item = (id: string, gib: number, state: CleaningItem["state"]): CleaningItem => ({ id, name: id, private: gib * GIB, to_trash: false, to_hold: false, state, step: null, done: null, total: null, says: null });
const cleaning = (items: CleaningItem[], freed: number | null): Cleaning => ({
  started_at: "2026-12-23T18:27:06Z",
  finished_at: "2026-12-23T18:32:26Z",
  stopping: false,
  free_before: freed === null ? null : 70 * GIB,
  free_after: freed === null ? null : 70 * GIB + freed,
  problem: null,
  items,
  by_agent: false,
});

describe("a clean's summary", () => {
  it("counts Docker's items apart, as their space stays in Docker's disk image", () => {
    const items = [item("/home/me/app/target", 18, "deleted"), item("docker:volume:app_db", 140, "deleted")];
    expect(removedWords(cleaning(items, 15.8 * GIB))).toBe("Deleted 18.0 GiB · Removed from Docker 140 GiB (stays inside Docker's disk image until it compacts) · Freed 15.8 GiB");
  });

  it("names only Docker when only Docker's items went, and leaves Docker out when none of its items did", () => {
    expect(removedWords(cleaning([item("docker:image:sha256:aa", 3, "deleted")], null))).toBe("Removed from Docker 3.0 GiB (stays inside Docker's disk image until it compacts)");
    expect(removedWords(cleaning([item("/home/me/app/target", 2, "deleted"), item("docker:volume:app_db", 140, "failed")], 2 * GIB))).toBe("Deleted 2.0 GiB · Freed 2.0 GiB");
  });
});
