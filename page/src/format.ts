import { formatLocalTime } from "solid-ditto";

const MIB = 2 ** 20;
const GIB = 2 ** 30;

/** Bytes as the page shows them, such as "34.5 MiB", "2.0 GiB", or "358 GiB". */
export function size(bytes: number): string {
  if (bytes === 0) return "0 bytes";
  if (bytes < MIB) return "under 1 MiB";
  if (bytes < GIB) return `${(bytes / MIB).toFixed(1)} MiB`;
  const gib = bytes / GIB;
  return gib < 100 ? `${gib.toFixed(1)} GiB` : `${Math.round(gib)} GiB`;
}

/** A change in bytes with its sign, such as "+18.0 GiB" or "−2.0 GiB"; null under 1 MiB either way. */
export function signedSize(bytes: number): string | null {
  if (Math.abs(bytes) < MIB) return null;
  return `${bytes > 0 ? "+" : "−"}${size(Math.abs(bytes))}`;
}

/** A count of things, such as "1 file", "48,210 files", or "1.2 million files". */
export function count(n: number, thing: string): string {
  const things = n === 1 ? thing : `${thing}s`;
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)} million ${things}`;
  return `${n.toLocaleString("en-US")} ${things}`;
}

/** An RFC 3339 time as a short local time: such as "9:58 AM" on the day `now` is, else as
 * `formatLocalTime` writes it. */
export function shortTime(at: string, now: Date = new Date()): string {
  const date = new Date(at);
  if (Number.isNaN(date.getTime())) return at;
  return date.toDateString() === now.toDateString() ? date.toLocaleTimeString(undefined, { timeStyle: "short" }) : formatLocalTime(date);
}

/** How long before `now` a time in seconds since 1970 was, such as "40 min ago", "11 h ago",
 * "5 days ago", or "3 weeks ago". */
export function ago(seconds: number, now: number = Date.now()): string {
  const minutes = Math.max(0, Math.floor((now / 1000 - seconds) / 60));
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return `${hours} h ago`;
  const days = Math.floor(hours / 24);
  if (days < 14) return `${days} days ago`;
  if (days < 60) return `${Math.floor(days / 7)} weeks ago`;
  return `${Math.floor(days / 30)} months ago`;
}
