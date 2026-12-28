// 代理の記録の見せ方の決まり（docs/DETAIL.md 12章）。画面の部品から離してあり、単独で試験する。
import type { Look, Turn } from "./inbox.ts";

/** `outside?record=` の `record`。記録した人、判断した人、発端 */
export interface Recorded { by: string | null; decided_by?: string | null; source: string | null; at: string; reason?: string | null }

/** `outside/said` の返事 */
export interface Said {
  state: "said" | "none" | "undone" | "undelivered" | "lost" | "not_found";
  words: { text: string; question: string | null; at: string }[];
  from: string | null;
}

export interface Proxy { record: Recorded; said?: Said; name: string }

const JUDGMENTS: Record<string, string> = {
  "task accept": "報告を受け入れた", "task return": "報告を差し戻した", "task ready": "作業を始められる状態にした", "task cancel": "作業を中止した",
  "task reopen": "作業を再開した", "task correct": "受入を訂正した", "task add": "作業を起票した", "task edit": "作業を直した",
  "task depend": "作業の依存を変えた", "task wait": "作業の待ちを変えた",
  "goal start": "目標を始めた", "goal abandon": "目標をやめた", "goal assess": "目標の条件を評価した", "goal achieve": "目標を達成にした",
  "goal reopen": "目標を再開した", "goal add": "目標を立てた", "goal edit": "目標を直した",
  "question ask": "問いを出した", "question answer": "問いに答えた", "question conclude": "問いの答えを確定した", "question defer": "問いを先送りした",
  "question withdraw": "問いを取り下げた", "question reopen": "問いを開き直した", "question edit": "問いを直した",
  "proposal accept": "変更案を採用した", "proposal return": "変更案を差し戻した", "proposal reject": "変更案を却下した",
  visibility: "公開範囲を変えた", "grant give": "権利を任せた", "grant revoke": "任せた権利を取り消した",
  "link add": "結び付きを足した", "link remove": "結び付きを外した", "doc revise": "文書を改訂した",
};
export const judgmentWords = (name = "") => JUDGMENTS[name] ?? `「${name}」の操作をした`;

/** 本人の記録なら、そうと強く示す言葉 */
export const ownWords = (turn: Turn) =>
  turn.own_result ? "この結果を出した本人の記録です。" : turn.by_author ? "この変更案を書いた本人の記録です。" : null;

/** 本人の記録を、上に並べる */
export const ownFirst = (turns: Turn[]) => [...turns.filter(ownWords), ...turns.filter((turn) => !ownWords(turn))];

export const SAID_WORDS: Record<Said["state"], string> = {
  said: "",
  none: "この番に、あなたの発言はありません。",
  undone: "この応答は、取り消されています。",
  undelivered: "この番は、送っていないか、届いたか分かりません。",
  lost: "元の会話は、消したか、控えから戻して失われています。",
  not_found: "元の番は、見つかりません。",
};

/** `acz:thread/<ID>#turn=<番号>` */
export function sourceTalk(source: string): { talk: string; turn: number } | null {
  const found = /^acz:thread\/([0-9A-Z]{26})#turn=([1-9]\d*)$/.exec(source);
  return found ? { talk: found[1], turn: Number(found[2]) } : null;
}

export interface Reply { state: "read" | "unavailable" | "unlinked"; why: string | null; position: string | null; item?: { title: string } | null; record?: Recorded | null }

/** 代理の記録を開く。元の発言を読めなければ、決めさせない（`said` が失敗すれば、そのまま失敗にする） */
export async function lookProxy(open: (ref: string, record?: string) => Promise<Reply>, said: (source: string) => Promise<Said>, row: Turn): Promise<Look<{ ref: string; rev: number; title: string; proxy: Proxy }>> {
  const told = await open(row.ref, row.record);
  if (told.state !== "read") return { failed: told.why ?? "つないでいない" };
  const { record } = told;
  if (!record) return { gone: true };
  const source = record.source && sourceTalk(record.source) ? record.source : null;
  // 記録した人の名前は、取れなければ参照のまま
  const actor = record.by?.startsWith("wmh:actor/") ? (await open(record.by)).item?.title : null;
  const name = actor ?? record.by?.replace(/^name:/, "") ?? "分からない";
  const proxy = { record, name, said: source ? await said(source) : undefined };
  return { item: { ref: row.ref, rev: row.rev, title: row.title, proxy }, position: told.position };
}
