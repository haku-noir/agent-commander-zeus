// 使った量の言葉。分からない応答があるときは、合計が分かる分だけだと分かるようにする。

/** プロバイダが知らせなかった値は、`null` か、合計に入っていない */
export interface Total { responses: number; unknown: number; input_tokens: number | null; cached_tokens: number | null; output_tokens: number | null }
export interface Usage {
  threads: (Total & { thread: string })[];
  providers: (Total & { provider: string })[];
  days: (Total & { day: string })[];
}

/** 利用枠の一つの、最後に知らされた値 */
export interface QuotaWindow {
  label: string; window_mins: number | null; used_percent: number | null; resets_at: string | null;
  status: "ok" | "warning" | "exhausted" | "unknown"; seen_at: string | null;
}
export interface Quota { providers: { provider: string; windows: QuotaWindow[] }[] }

const STATUS = { ok: "上限まで余裕がある", warning: "上限が近い", exhausted: "上限に達した", unknown: "状態は分からない" };

export function spanWords(mins: number | null): string {
  if (mins === null) return "長さは分からない";
  if (mins % 1440 === 0) return `${mins / 1440}日`;
  return mins % 60 === 0 ? `${mins / 60}時間` : `${mins}分`;
}

/** 使った割合と状態。戻る時刻を過ぎた値は、今の値として出さない */
export function leftWords(one: QuotaWindow, now: number): string {
  if (one.resets_at && Date.parse(one.resets_at) <= now) return "戻る時刻を過ぎた。今の値は、まだ知らされていない";
  const used = one.used_percent === null ? "使った割合は分からない" : `${one.used_percent.toLocaleString("ja-JP", { maximumFractionDigits: 1 })}%使った`;
  return `${used}。${STATUS[one.status]}`;
}

/** 合計の一つ。分からない応答があれば、それより多いかもしれない */
export function amount(tokens: number | null, unknown: number): string {
  if (tokens === null) return "分からない";
  return `${tokens.toLocaleString("ja-JP")}${unknown ? "以上" : ""}`;
}

/** 出力の多い順。分からないものは後 */
export const heavy = <T extends Total>(rows: T[]) =>
  [...rows].sort((a, b) => (b.output_tokens ?? -1) - (a.output_tokens ?? -1));
