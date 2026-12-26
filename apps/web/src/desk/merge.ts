// 読み足したものを、前に読んだものと合わせる。
import type { Event } from "./types.ts";

/** 中身が同じか。サーバーの同じ口が返すものは、欄の順も同じ。 */
export const same = (a: unknown, b: unknown) => a === b || JSON.stringify(a) === JSON.stringify(b);

/**
 * 同じものは後の方を使い、番号の順に並べる。中身が変わらない行は前の物のまま、全部が変わらなければ
 * 前の並びのまま返すので、画面は変わった行だけを描き直せる。
 */
export function merged<T, K extends string | number>(before: T[], after: T[], key: (one: T) => K): T[] {
  const all = new Map(before.map((one) => [key(one), one]));
  for (const one of after) if (!same(all.get(key(one)), one)) all.set(key(one), one);
  const made = [...all].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([, one]) => one);
  return made.length === before.length && made.every((one, at) => one === before[at]) ? before : made;
}

/** 最後に入力のあった順。 */
export function byLast<T extends { id: string; last_at: string | null; created_at: string }>(talks: T[]): T[] {
  const at = (one: T) => `${one.last_at ?? one.created_at} ${one.id}`;
  return [...talks].sort((a, b) => (at(a) < at(b) ? 1 : -1));
}

/** 流れてきた文章のうち、まだ保存されていない終わりの部分。初めの方は、保存した文章の終わりと重なる。 */
export function unsaved(saved: string, writing: string): string {
  let same = Math.min(saved.length, writing.length);
  while (!saved.endsWith(writing.slice(0, same))) same--;
  return writing.slice(same);
}

/** 一続きの文章は、保存の切れ目で分かれているので、つなぐ。まだ保存されていない文章も、終わりに足す。 */
export function joined(events: Event[], writing: string): Event[] {
  const lines: Event[] = [];
  const rest: Event = { seq: Infinity, id: "", turn: 0, kind: "agent", text: writing, data: null, result: null };
  for (const one of writing ? [...events, rest] : events) {
    const last = lines.at(-1);
    if (one.kind === "agent" && last?.kind === "agent") lines[lines.length - 1] = { ...last, text: `${last.text}${one.text}` };
    else lines.push(one);
  }
  return lines;
}

/** 応答した順。まだ応答していないものは、終わりに置く。待ちは、いちばん後に、サーバーの決めた送る順に置く。 */
export function answered<T extends { number: number; order: number | null; line: number | null }>(turns: T[]): T[] {
  const at = (one: T) => [one.order ?? Infinity, one.line ?? 0, one.number];
  return [...turns].sort((a, b) => {
    const [x, y] = [at(a), at(b)];
    const first = x.findIndex((value, i) => value !== y[i]);
    return first < 0 ? 0 : x[first] < y[first] ? -1 : 1;
  });
}
