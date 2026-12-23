import { Show } from "solid-js";
import { ViewBlock, type SeriesView } from "solid-ditto/viz";
import type { HistoryLine } from "./api.gen";
import { shortTime, signedSize, size } from "./format";

const GIB = 2 ** 30;
const DAY_MS = 24 * 3_600_000;
const gib = (bytes: number) => Math.round((bytes / GIB) * 10) / 10;

/**
 * Ditto's series view of free space, the number a full disk is about, alone on its scale, by when
 * each scan finished, on a time axis Ditto labels in the reader's time zone. The title says
 * "since 9:52 AM" until there is a day of scans.
 */
export function historyView(history: HistoryLine[], now: Date = new Date()): SeriesView {
  const first = history[0];
  const last = history[history.length - 1];
  const span = new Date(last.at).getTime() - new Date(first.at).getTime();
  const change = signedSize(last.free - first.free);
  return {
    ditto_view: 2,
    kind: "series",
    title: span < DAY_MS ? `Free space since ${shortTime(first.at, now)}` : "Free space, last 30 days",
    summary: `${size(last.free)} free${change ? `, ${change} since ${shortTime(first.at, now)}` : `, as at ${shortTime(first.at, now)}`}.`,
    metric: { label: "free space", unit: "GiB", min: 0 },
    data: {
      x: { label: "scan finished", kind: "time" },
      lines: [{ id: "free", label: "free", points: history.map((line) => [line.at, gib(line.free)]) }],
    },
  };
}

/** The chart of free space, once there are two scans to draw a line between, 120 pixels tall so
 * the disk map below stays in view. Ditto's ViewBlock checks the view before drawing it, and shows
 * what's wrong instead if it fails. */
export function History(props: { history: HistoryLine[] }) {
  return (
    <Show when={props.history.length >= 2}>
      <ViewBlock source={JSON.stringify(historyView(props.history))} chartHeight={120} />
    </Show>
  );
}
