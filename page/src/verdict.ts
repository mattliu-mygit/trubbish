import type { Verdict } from "./api.gen";

/** What a verdict's chip and words need of an item or a folder in one. */
type Judged = { verdict: Verdict | null; written_recently?: unknown };

/** Whether it is build output or a cache that only a recent write makes Check first: offered to a
 * clean the user confirms, at a cost its recent-write check says. */
export const checkFirstRecent = (judged: Judged) => judged.verdict?.is === "check_first" && !!judged.written_recently;

/** A verdict as a row's chip says it. */
const VERDICT_CHIP: Record<Verdict["is"], string> = { can_be_deleted: "Can be deleted", check_first: "Check first", in_use: "In use", kept: "Kept" };

/** A row's chip: its verdict, or "Written recently" for what only a recent write keeps in use,
 * "Check first · written recently" for what it makes Check first. */
export function chipWords(judged: Judged): string {
  if (checkFirstRecent(judged)) return "Check first · written recently";
  if (judged.written_recently) return "Written recently";
  return judged.verdict ? VERDICT_CHIP[judged.verdict.is] : "";
}
