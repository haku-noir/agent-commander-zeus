// 使った量の言葉。分からない応答があるときは、合計が分かる分だけだと分かるようにする。

/** プロバイダが知らせなかった値は、`null` か、合計に入っていない */
export interface Total { responses: number; unknown: number; input_tokens: number | null; cached_tokens: number | null; output_tokens: number | null }
export interface Usage {
  threads: (Total & { thread: string })[];
  providers: (Total & { provider: string })[];
  days: (Total & { day: string })[];
}

/** 合計の一つ。分からない応答があれば、それより多いかもしれない */
export function amount(tokens: number | null, unknown: number): string {
  if (tokens === null) return "分からない";
  return `${tokens.toLocaleString("ja-JP")}${unknown ? "以上" : ""}`;
}

/** 出力の多い順。分からないものは後 */
export const heavy = <T extends Total>(rows: T[]) =>
  [...rows].sort((a, b) => (b.output_tokens ?? -1) - (a.output_tokens ?? -1));
