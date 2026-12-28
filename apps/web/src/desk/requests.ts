// 担当と依頼の画面の、並べ方と言葉。
import { visible } from "./permit.ts";
import type { Talk } from "./types.ts";

export interface Letter {
  id: string; kind: "request" | "question";
  /** 送った側と受けた側の、今の会話 */
  sender: string; receiver: string;
  /** 次に動くべき会話 */
  holder: string;
  task_ref: string | null; task_version: number | null; body: string; created_at: string;
  accepted_at: string | null; reminded_at: string | null; silent_at: string | null;
}
export interface Requests { letters: Letter[]; cycles: string[][] }
export interface StuckRun {
  ref: string; rev: number; title: string | null; task: string | null; started_at: string | null; executor: string;
  /** その担当が今いる会話。なければ `null` */
  thread: string | null;
  /** 試行を始めた会話 */
  from: string;
}
export interface Stuck { state: "read" | "unavailable" | "unlinked"; why: string | null; position: string | null; more: boolean; runs: StuckRun[] | null }

export const KIND_WORDS = { request: "依頼", question: "質問" };

/** 番を持たない側。返事を待っている */
export const waiter = (one: Letter) => (one.holder === one.receiver ? one.sender : one.receiver);

/** その一件の、今の様子。`name` は会話の呼び名 */
export function stageWords(one: Letter, name: (thread: string) => string): string {
  const words = [`${name(one.holder)} の番`];
  if (one.holder === one.sender) words.push("質問が返っている");
  else if (one.accepted_at) words.push("引き受けた");
  if (one.silent_at) words.push("返信がない");
  else if (one.reminded_at) words.push("催促した");
  return words.join("、");
}

/** 担当の欄の言葉。WMHにつないでいなければ、出さない */
export function actorWords(talk: Talk, linked: boolean): string | null {
  if (!linked) return null;
  // つないでいるのに欄がないのは、読めなかったとき
  if (talk.actor === undefined) return "担当の名前を取得できない";
  if (talk.registering?.state === "pending") return "担当の登録待ち";
  if (talk.registering?.state === "refused") return "担当の登録を断られた";
  if (talk.actor === null) return "担当なし";
  return talk.actor.name === null ? "担当の名前は取得できない" : `担当：${visible(talk.actor.name)}`;
}

export interface Seat { talk: Talk; received: Letter[]; sent: Letter[]; waitingFor: string[] }

/** 会話ごと。依頼か担当か止めている理由がある、保管していない会話を、一覧の順に */
export function seats(talks: Talk[], letters: Letter[]): Seat[] {
  return talks.filter((talk) => !talk.archived_at).flatMap((talk) => {
    const received = letters.filter((one) => one.receiver === talk.id);
    const sent = letters.filter((one) => one.sender === talk.id);
    if (!received.length && !sent.length && !talk.holds.length && !talk.actor && !talk.registering) return [];
    const waitingFor = [...new Set(letters.filter((one) => waiter(one) === talk.id).map((one) => one.holder))];
    return [{ talk, received, sent, waitingFor }];
  });
}
