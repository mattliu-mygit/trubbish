import type { OldFiles } from "./api.gen";
import { size } from "./format";
import { OLD_FILES, type PageStore } from "./store";

/** The option to clean only the old files of the item or folder `id`, which only a recent write
 * holds back: a checkbox selecting `old-files:<id>`, with what it frees, `old`, and what it keeps
 * of `whole`, written in the last `hours`. */
export function OldFilesOption(props: { store: PageStore; id: string; old: OldFiles; whole: number; hours: number }) {
  const key = () => `${OLD_FILES}${props.id}`;
  const checked = () => props.store.selected().has(key());
  const toggle = () => {
    const next = new Set(props.store.selected());
    if (next.has(key())) next.delete(key());
    else next.add(key());
    props.store.setSelected(next);
  };
  const kept = () => Math.max(0, props.whole - props.old.private);
  return (
    <label class="t-old-files">
      <input type="checkbox" checked={checked()} onChange={toggle} aria-label={`Clean old files in ${props.id}`} />
      <span>
        Clean old files (frees ~{size(props.old.private)}, keeps {size(kept())} written in the last {props.hours} h)
      </span>
    </label>
  );
}
