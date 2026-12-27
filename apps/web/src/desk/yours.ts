// 「あなたの番」に並べるものの決まり。画面の部品から離してあり、単独で試験する。

import type { Approval, Talk, Turn } from "./types.ts";

/** 送り終えていないpushは、決めた後も出しておく。 */
export const isOpen = (one: Approval) => one.state === "waiting" || ["sending", "unknown"].includes(one.push?.send_state ?? "");

/** 古い順。新しく来たものは下に足すので、押そうとしたボタンが動かない。 */
export const oldest = <T>(list: T[], at: (one: T) => string): T[] => [...list].sort((a, b) => at(a).localeCompare(at(b)));

export function approvalGroups(approvals: Approval[]) {
  const open = oldest(approvals.filter(isOpen), (one) => one.created_at);
  return {
    permits: open.filter((one) => one.kind !== "ask" && !one.push),
    asks: open.filter((one) => one.kind === "ask"),
    pushes: open.filter((one) => one.push),
  };
}

/** 届いたか分からないTurnと差し込み。`input` は、差し込みの番号。 */
export const unsure = (turns: Turn[]) =>
  turns.flatMap((turn) => [
    ...(turn.state === "unknown" ? [{ turn: turn.number, input: null, what: "入力", inputs: turn.inputs.filter((one) => !one.withdrawn) }] : []),
    ...turn.inputs.filter((one) => one.steer === "unknown").map((one) => ({ turn: turn.number, input: one.id as string | null, what: "差し込み", inputs: [one] })),
  ]);

/** 利用者が決めるまで進まない理由のうち、送ってよいかの確認のほか。 */
const STOPS = ["recovery", "cannot_start", "round_trip", "too_large"];

export function talkGroups(talks: Talk[]) {
  const open = oldest(talks.filter((one) => !one.archived_at), (one) => one.last_at ?? one.created_at);
  return {
    unknown: open.filter((one) => one.unknown > 0),
    confirm: open.filter((one) => one.holds.some((hold) => hold.reason === "confirm_send")),
    stops: open.flatMap((talk) =>
      talk.holds
        .filter((hold) => STOPS.includes(hold.reason) || (hold.reason === "actor_pending" && talk.registering?.state === "refused"))
        .map((hold) => ({ talk, hold })),
    ),
  };
}

export interface Row<T> {
  key: string;
  item: T;
  /** なくなった時刻。あるものは、結果を見せるために残している。 */
  gone: number | null;
}

/**
 * 前に出した並びを保つ。なくなったものは、`keep` ミリ秒の間、同じ所に残す。新しいものは、下に足す。
 */
export function linger<T>(before: Row<T>[], now: { key: string; item: T }[], at: number, keep: number): Row<T>[] {
  const here = new Map(now.map((one) => [one.key, one.item]));
  const stay = before.flatMap((row): Row<T>[] => {
    if (here.has(row.key)) return [{ key: row.key, item: here.get(row.key)!, gone: null }];
    const gone = row.gone ?? at;
    return at - gone < keep ? [{ ...row, gone }] : [];
  });
  const known = new Set(stay.map((row) => row.key));
  return [...stay, ...now.filter((one) => !known.has(one.key)).map((one) => ({ ...one, gone: null }))];
}
