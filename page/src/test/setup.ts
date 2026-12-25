import "@testing-library/jest-dom/vitest";
import { afterEach, beforeEach, vi } from "vitest";
import { cleanup } from "./render";

// Solid's dev build warns with STRICT_READ_UNTRACKED when a component reads a reactive value
// outside JSX, a memo, or an effect, which then never updates; a test that draws such a read fails.
const untrackedReads: string[] = [];
for (const level of ["warn", "error"] as const) {
  const write = console[level].bind(console);
  console[level] = (...args: unknown[]) => {
    if (typeof args[0] === "string" && args[0].startsWith("[STRICT_READ_UNTRACKED] Reactive value")) untrackedReads.push(args[0]);
    write(...args);
  };
}

// Each test gets empty storage of its own, the same on every Node. jsdom's localStorage lasts for
// a whole test file, so the tab one test chooses (the page keeps it there) would open every later
// test on it; Node 25 and later put their own localStorage, absent without --localstorage-file, in
// place of jsdom's, which hid that on such a Node. A test that needs saved values sets them
// with localStorage.setItem.
beforeEach(() => {
  const kept = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => kept.get(key) ?? null,
    setItem: (key: string, value: string) => void kept.set(key, String(value)),
    removeItem: (key: string) => void kept.delete(key),
    clear: () => kept.clear(),
    key: (index: number) => [...kept.keys()][index] ?? null,
    get length() {
      return kept.size;
    },
  } satisfies Storage);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  const reads = untrackedReads.splice(0);
  if (reads.length) throw new Error(`Solid warned about ${reads.length} untracked reads, the first: ${reads[0]}`);
});

// jsdom has no ResizeObserver, which the package's Zag.js components observe sizes with.
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
