import { Show } from "solid-js";
import { ViewBlock, type SeriesView } from "solid-ditto/viz";
import type { HistoryLine } from "./api.gen";
import { shortTime, signedSize, size } from "./format";

const GIB = 2 ** 30;
const HOUR_MS = 3_600_000;
const DAY_MS = 24 * HOUR_MS;
const gib = (bytes: number) => Math.round((bytes / GIB) * 10) / 10;

/**
 * Ditto's series view of free space, the number a full disk is about, alone on its scale, by when
 * each scan finished. Ditto writes time axes in UTC, so the x axis counts hours, or past two days
 * days, before the last scan, whose local time names the axis. The title says "since 9:52 AM"
 * until there is a day of scans.
 */
export function historyView(history: HistoryLine[], now: Date = new Date()): SeriesView {
  const first = history[0];
  const last = history[history.length - 1];
  const end = new Date(last.at).getTime();
  const span = end - new Date(first.at).getTime();
  const [unit, ms] = span > 2 * DAY_MS ? ["days", DAY_MS] : ["hours", HOUR_MS];
  const change = signedSize(last.free - first.free);
  return {
    ditto_view: 2,
    kind: "series",
    title: span < DAY_MS ? `Free space since ${shortTime(first.at, now)}` : "Free space, last 30 days",
    summary: `${size(last.free)} free${change ? `, ${change} since ${shortTime(first.at, now)}` : `, as at ${shortTime(first.at, now)}`}.`,
    metric: { label: "free space", unit: "GiB", min: 0 },
    data: {
      x: { label: `${unit} before ${shortTime(last.at, now)}`, kind: "number" },
      lines: [{ id: "free", label: "free", points: history.map((line) => [Math.round(((new Date(line.at).getTime() - end) / ms) * 10) / 10, gib(line.free)]) }],
    },
  };
}

/** The chart of free space, once there are two scans to draw a line between. Ditto's ViewBlock
 * checks the view before drawing it, and shows what's wrong instead if it fails. */
export function History(props: { history: HistoryLine[] }) {
  return (
    <Show when={props.history.length >= 2}>
      <ViewBlock source={JSON.stringify(historyView(props.history))} />
    </Show>
  );
}
