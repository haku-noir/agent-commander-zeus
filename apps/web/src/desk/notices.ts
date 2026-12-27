// 知らせを、会話ごとにまとめる。
import type { Notice } from "./types.ts";

export interface Bundle {
  /** 会話のない知らせは `null`。 */
  thread: string | null;
  /** 新しい順。 */
  notices: Notice[];
  unread: string[];
}

/** 読んでいないもののある組が上。その中と残りは、新しい順。 */
export function bundles(notices: Notice[]): Bundle[] {
  const of = new Map<string | null, Notice[]>();
  for (const one of [...notices].sort((a, b) => b.at.localeCompare(a.at))) of.set(one.thread, [...(of.get(one.thread) ?? []), one]);
  const made = [...of].map(([thread, list]) => ({ thread, notices: list, unread: list.filter((one) => !one.read).map((one) => one.id) }));
  return made.sort((a, b) => Number(!!b.unread.length) - Number(!!a.unread.length) || b.notices[0].at.localeCompare(a.notices[0].at));
}
