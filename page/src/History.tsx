import { Show } from "solid-js";
import { ViewBlock, type SeriesView } from "solid-ditto/viz";
import type { HistoryLine } from "./api.gen";
import { localTime, signedSize, size } from "./format";

const GIB = 2 ** 30;
const gib = (bytes: number) => Math.round((bytes / GIB) * 10) / 10;

/** Ditto's series view of the last 30 days: what the disk used and what could be deleted, in GiB,
 * by when each scan finished. */
export function historyView(history: HistoryLine[]): SeriesView {
  const first = history[0];
  const last = history[history.length - 1];
  const grew = signedSize(last.used - first.used);
  return {
    ditto_view: 2,
    kind: "series",
    title: "Disk use, last 30 days",
    summary: `${size(last.used)} used${grew ? `, ${grew} since ${localTime(first.at)}` : `, as on ${localTime(first.at)}`}.`,
    metric: { label: "size", unit: "GiB", min: 0 },
    data: {
      x: { label: "scan", kind: "time" },
      lines: [
        { id: "used", label: "used", points: history.map((line) => [line.at, gib(line.used)]) },
        { id: "can_be_deleted", label: "can be deleted", points: history.map((line) => [line.at, gib(line.can_be_deleted)]) },
      ],
    },
  };
}

/** The chart of the last 30 days, once there are two scans to draw a line between. Ditto's
 * ViewBlock checks the view before drawing it, and shows what's wrong instead if it fails. */
export function History(props: { history: HistoryLine[] }) {
  return (
    <Show when={props.history.length >= 2}>
      <ViewBlock source={JSON.stringify(historyView(props.history))} />
    </Show>
  );
}
