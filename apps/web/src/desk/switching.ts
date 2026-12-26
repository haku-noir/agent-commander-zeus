// プロバイダの切替で、番号を見て選ぶときの決まり。
//
// 「ここまでで続ける」は、応答した順で、最初の送れない番号から後をすべて外す。だから、後の番号だけを選んでも渡らない。
// 前の番号から順に選び、外すと、後の印も外す。

import type { SwitchView } from "./types.ts";

export type Pick =
  /** 印を付けて、渡す。 */
  | "allowed"
  /** 前の番号を渡すと決めたので、印がなくても渡る。 */
  | "freed"
  /** 印を付けられる。 */
  | "open"
  /** 前の番号に印がないので、選んでも渡らない。 */
  | "later"
  /** 読んだものの記録が足りず、見ても渡せない。 */
  | "never";

/** `first` は何も選ばずに確かめた結果、`now` は選んだ番号で確かめた結果。 */
export function picks(first: SwitchView, now: SwitchView): { turn: number; pick: Pick }[] {
  let ahead = true;
  return first.blocked.map((turn) => {
    const pick: Pick =
      now.allow.includes(turn) ? "allowed"
      : !now.blocked.includes(turn) ? "freed"
      : now.unverified.includes(turn) ? "never"
      : ahead ? "open" : "later";
    ahead &&= pick === "allowed" || pick === "freed";
    return { turn, pick };
  });
}

/** 印を付けるか外した後の番号。`order` は、応答した順の番号。 */
export function chosen(order: number[], before: number[], turn: number, on: boolean): number[] {
  if (on) return [...before, turn];
  const from = order.indexOf(turn);
  return before.filter((one) => order.indexOf(one) < from);
}

/** 渡るものと、渡らないもの。押す前に出す。 */
export function sends(view: SwitchView, name: string): string {
  if (!view.blocked.length) return `これまでの会話を、${name}に渡す。`;
  if (view.until === null) return `これまでの応答は、${name}に渡さない。`;
  return `${view.until}番までの会話を、${name}に渡す。${view.blocked[0]}番から後は、渡さない。`;
}
