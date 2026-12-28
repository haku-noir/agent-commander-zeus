// 会話を変える操作（巻き戻し、分岐、続ける、保管）の、答えの形と言葉。画面の部品から離してあり、単独で試験する。
import type { Input, Turn } from "./types.ts";
import { shownName } from "./words.ts";

export interface Moved { id: string; kind: string; peer?: string; text?: string }

export interface RewindShown {
  /** そのまま、行う口に渡す。 */
  seen: { rev: number; generation: string; turns: number[]; again: string[]; withdrawn: string[] };
  again: Moved[]; withdrawn: Moved[]; called_off: Moved[]; approvals: Record<string, number>; replies_waiting: number;
  note: { version: number; items: number }; note_after: { version: number; items: number }; awaited: number; background?: string;
  kept: {
    files: string[]; products: string[]; pushes: { id: string; remote: string; state: string }[]; started: string[];
    received: { thread: string; count: number }[];
  };
}

export interface ForkShown {
  at: number; turns: number; workspace: string; products: string[];
  left: {
    waiting: number; to_answer: number; awaiting: number; approvals: number; clearances: number; grants: number;
    awaited: number; actor?: string;
  };
}

export interface Leaving {
  answering: boolean; letters: { id: string; kind: string; mine: boolean; peer: string }[]; unrecorded: number; inputs: string[];
  /** 担当を「活動の終わり」にするかを、尋ねてよい */
  retire: boolean;
}

export const LETTERS: Record<string, string> = { request: "依頼", question: "質問", notice: "連絡" };

export interface Value { all: "allow" | "deny"; except?: Record<string, "allow" | "deny"> }

export const deniedFor = (value: Value, provider: string) => (value.except?.[provider] ?? value.all) === "deny";

/** 続きの会話が、前の会話より緩ければ、両方を満たす値。緩くなければ `null`。緩いまま、前の会話の入力は送れない */
export function tighten(later: Value, former: Value): Value | null {
  const of = (value: Value, name: string) => value.except?.[name] ?? value.all;
  const either = (a: "allow" | "deny", b: "allow" | "deny") => (a === "deny" || b === "deny" ? "deny" : "allow");
  const names = [...new Set([...Object.keys(later.except ?? {}), ...Object.keys(former.except ?? {})])];
  const looser = (later.all === "allow" && former.all === "deny") || names.some((name) => of(later, name) === "allow" && of(former, name) === "deny");
  if (!looser) return null;
  const all = either(later.all, former.all);
  const except = names.map((name) => [name, either(of(later, name), of(former, name))] as const).filter(([, access]) => access !== all);
  return except.length ? { all, except: Object.fromEntries(except) } : { all };
}

/** 印を外した先を送れなくする値。全体の値（`all`）は変えず、例外だけを変える。知らないプロバイダの扱いを変えないため */
export function withDenied(own: Value, providers: string[], denied: string[]): Value {
  const except = { ...own.except };
  for (const name of providers) {
    const access = denied.includes(name) ? "deny" : "allow";
    if (access === own.all) delete except[name];
    else except[name] = access;
  }
  return Object.keys(except).length ? { all: own.all, except } : { all: own.all };
}

/** 続いた番号はまとめる。「3番、5〜7番」 */
export function ranges(numbers: number[]): string {
  const found: [number, number][] = [];
  for (const no of [...numbers].sort((a, b) => a - b)) {
    const last = found.at(-1);
    if (last && no === last[1] + 1) last[1] = no;
    else found.push([no, no]);
  }
  return found.map(([from, to]) => (from === to ? `${from}番` : `${from}〜${to}番`)).join("、");
}

/** 分岐で写さないもの。元の会話にある数。ないものは出さない。 */
export function leftWords(left: ForkShown["left"], actor: string | null): string[] {
  const counted: [number, string][] = [
    [left.waiting, "待っている入力のある応答"], [left.to_answer, "まだ返していない依頼と質問"], [left.awaiting, "返事を待っている依頼と質問"],
    [left.approvals, "答え待ちの問いと許可"], [left.clearances, "見て渡すと許した範囲"], [left.grants, "この会話だけのpushの許し"],
    [left.awaited, "WMHとKBPの答え待ち"],
  ];
  const words = counted.filter(([count]) => count > 0).map(([count, what]) => `${what} ${count}件`);
  // 番号は出さない
  return left.actor ? [...words, `担当（${shownName(actor, "名前は取得できない")}）`] : words;
}

/** 前の会話に残る、まだ送っていない利用者の入力。問いへの答えは、続きの会話へ移る。 */
export const staying = (turns: Turn[]): Input[] =>
  turns.filter((turn) => turn.state === "waiting").flatMap((turn) => turn.inputs)
    .filter((one) => one.kind === "user" && !one.withdrawn && !one.answers_ask);
