// 代理の記録の見せ方の決まり（docs/DETAIL.md 12章）。画面の部品から離してあり、単独で試験する。
import type { Look, Turn } from "./inbox.ts";

/** `outside?record=` の `record`。記録した人、判断した人、発端 */
export interface Recorded { by: string | null; decided_by?: string | null; source: string | null; at: string; reason?: string | null; content?: Content | null }

export interface Happened { type: string; field?: string; from?: string | null; to?: string | null; reason?: string | null }
interface Numbered { no: number; label: string; text?: string | null }
/** `record.content`。行の `op` と同じ判断から、サーバーが読んだもの */
export type Content =
  | { kind: "conclusion"; choice: Numbered | null; text: string | null; scope?: string | null; version: number; old: boolean }
  | { kind: "answers"; answers: { kind: string; text: string }[]; version: number; old: boolean }
  | { kind: "criteria"; criteria: unknown[] }
  | { kind: "acceptance"; report: string; title: string; meets_current?: boolean; note?: string | null }
  | { kind: "returned"; report: string; title: string; reason: string; withdrawn: boolean }
  | { kind: "grant"; grants: { right: string; name: string; may_delegate?: boolean; on_behalf_of?: string | null; revoked?: boolean; reason?: string | null }[] }
  | { kind: "events"; events: Happened[]; condition: string | null; made: unknown }
  | { kind: "decision"; result: string; proposal: string }
  | { kind: "unread"; why: string };

const KNOWN = ["conclusion", "answers", "criteria", "acceptance", "returned", "grant", "events", "decision"];
/** 何を記録したかを読めていなければ、わけ。読めていれば `null`。読めていないものは、認めさせない */
export function unreadWhy(record: Recorded): string | null {
  const content = record.content;
  if (!content) return "返事に中身がない";
  if (content.kind === "unread") return content.why;
  return KNOWN.includes(content.kind) ? null : "この画面の知らない形";
}

export const STATE_WORDS: Record<string, string> = {
  candidate: "候補", active: "取り組み中", achieved: "達成", abandoned: "中止", open: "開いている", deferred: "先送り", resolved: "解決", withdrawn: "取り下げ",
  draft: "下書き", ready: "着手できる", in_progress: "作業中", in_review: "受入待ち", done: "完了", cancelled: "中止", running: "実行中", succeeded: "成功",
  failed: "失敗", interrupted: "中断", unknown: "不明", pending: "受入待ち", accepted: "受入", returned: "差し戻し", corrected: "訂正済み", recorded: "記録",
  available: "使える", unverified: "未確認", lost: "失われた", current: "現行", replaced: "置き換え", rejected: "却下", retired: "終了",
};
export const RIGHT_WORDS: Record<string, string> = {
  manage: "管理", plan: "計画", accept: "受入", achieve: "達成の判断", answer: "問いへの回答", "own-results": "自分の結果の受入",
};
const EVENTS: Record<string, string> = {
  created: "作った", version: "版", state: "状態", edited: "直した", run: "実行", answer: "回答", acceptance: "受入", assessment: "評価",
  assignment: "担当", rights: "権利", link: "結び付き", integration: "取り込み", visibility: "公開範囲", replaced: "置き換え",
};
const FIELDS: Record<string, string> = { title: "題", summary: "要点", name: "名前", dependency: "依存", derived_from: "内容の元", reference: "参照", wait: "待つ理由" };
export const eventWords = (type: string, field?: string) => `${EVENTS[type] ?? `「${type}」`}${field ? `（${FIELDS[field] ?? field}）` : ""}`;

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
  "link add": "結び付きを足した", "link remove": "結び付きを外した", "doc add": "文書を足した", "doc revise": "文書を改訂した",
  "goal require": "目標の条件を変えた", "task take": "作業を引き受けた", "run start": "実行を始めた", "run report": "報告を出した", "run settle": "実行の結果を確定した",
  "artifact add": "成果物を足した", "artifact version": "成果物の版を足した", "artifact integrated": "成果物の取り込みを記録した",
  "project add": "案件を足した", "project edit": "案件を直した", "actor add": "担当を足した", "actor edit": "担当を直した",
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
