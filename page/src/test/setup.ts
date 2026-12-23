import "@testing-library/jest-dom/vitest";
import { afterEach } from "vitest";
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

afterEach(() => {
  cleanup();
  const reads = untrackedReads.splice(0);
  if (reads.length) throw new Error(`Solid warned about ${reads.length} untracked reads, the first: ${reads[0]}`);
});

// jsdom has no ResizeObserver, which the package's Zag.js components observe sizes with.
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
