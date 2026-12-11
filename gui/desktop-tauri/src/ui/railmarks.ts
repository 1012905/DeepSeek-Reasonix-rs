import type { Item } from "../state/session";

export interface RailMark {
  id: string;
  text: string;
  at: number;
  msgIndex?: number;
  block: number;
  within: number;
  of: number;
  files: number;
}

export function railMarks(items: Item[], filesOf: (id: string) => number): RailMark[] {
  const marks: RailMark[] = [];
  for (let i = 0; i < items.length; i++) {
    const it = items[i];
    if (it.t !== "user") continue;
    marks.push({
      id: it.id,
      text: it.text,
      at: i,
      msgIndex: it.msgIndex,
      block: i,
      within: 0,
      of: 1,
      files: filesOf(it.id),
    });
  }
  return marks;
}
