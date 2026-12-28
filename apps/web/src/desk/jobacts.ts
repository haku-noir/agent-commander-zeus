// 「仕事」から変える操作の決まり。どの様子で何ができるか、何を送るか。画面の部品から離してあり、単独で試験する。
import { type Decision, base, decisionWords } from "./inbox.ts";
import type { Kind } from "./jobs.ts";

export type Way =
  | "question.ask" | "task.add" | "goal.add" | "question.edit" | "task.edit" | "goal.edit" | "task.ready" | "goal.start"
  | "task.cancel" | "task.reopen" | "task.correct" | "goal.abandon" | "goal.reopen" | "question.withdraw" | "question.reopen";

/** ボタンの言葉と、押すと起きること */
export const WAYS: Record<Way | "grant.give" | "grant.revoke" | "visibility" | "run.settle", [string, string]> = {
  "question.ask": ["問いを起票する", "新しい問いを作る。"],
  "task.add": ["作業を起票する", "新しい作業を作る。"],
  "goal.add": ["目標を起票する", "新しい目標を作る。"],
  "question.edit": ["直す", "直した項目だけを送る。"],
  "task.edit": ["直す", "直した項目だけを送る。"],
  "goal.edit": ["直す", "直した項目だけを送る。"],
  "task.ready": ["依頼できるようにする", "担当が引き受けられるようになる。"],
  "goal.start": ["始める", "目標に取り組み始める。"],
  "task.cancel": ["中止する", "作業は終わりになる。子の作業も一緒に中止する。"],
  "task.reopen": ["やり直す", "中止した作業を、下書きに戻す。"],
  "task.correct": ["受け入れを訂正する", "受け入れを取り消して、作業を進行中に戻す。"],
  "goal.abandon": ["取り下げる", "目標は終わりになる。"],
  "goal.reopen": ["やり直す", "目標を、もう一度取り組み中にする。"],
  "question.withdraw": ["取り下げる", "問いは終わりになる。答えは待たない。"],
  "question.reopen": ["開き直す", "問いを、もう一度答え待ちにする。"],
  "grant.give": ["任せる", "選んだことを、相手ができるようになる。"],
  "grant.revoke": ["取り消す", "相手は、任されたことができなくなる。"],
  visibility: ["公開範囲を変える", "送ってよいAIと、外への公開を変える。"],
  "run.settle": ["不明にする", "止まったままの実行を、結果の分からないものとして締める。"],
};

const WAYS_OF: Record<Kind, Record<string, Way[]>> = {
  goal: { candidate: ["goal.edit", "goal.start", "goal.abandon"], active: ["goal.edit", "goal.abandon"], achieved: ["goal.reopen"], abandoned: ["goal.reopen"] },
  question: { open: ["question.edit", "question.withdraw"], deferred: ["question.edit", "question.reopen", "question.withdraw"], resolved: ["question.reopen"], withdrawn: ["question.reopen"] },
  task: {
    draft: ["task.edit", "task.ready", "task.cancel"], ready: ["task.edit", "task.cancel"], in_progress: ["task.edit", "task.cancel"],
    in_review: ["task.edit", "task.cancel"], done: ["task.correct"], cancelled: ["task.reopen"],
  },
};
export const waysOf = (kind: Kind, state: string): Way[] => WAYS_OF[kind][state] ?? [];

/** わけを書いてもらう操作 */
export const NEEDS_REASON = new Set<string>(["task.cancel", "task.reopen", "task.correct", "goal.abandon", "goal.reopen", "question.withdraw", "question.reopen"]);
/** やめる向きの操作と、確かめの窓の題。初めの焦点は「やめる」に置く */
export const ENDS: Record<string, string> = { "task.cancel": "作業を中止しますか", "goal.abandon": "目標を取り下げますか", "question.withdraw": "問いを取り下げますか" };

export interface Form {
  title: string; summary: string; purpose: string; outcome: string; scope: string; out_of_scope: string; integrate_into: string; text: string; recommended_reason: string;
  /** 条件か選択肢。1行に一つ */
  lines: string;
  recommended: string; assignee: string; goal: string; to: string; ready: boolean;
}
type Words = "title" | "summary" | "purpose" | "outcome" | "scope" | "out_of_scope" | "integrate_into" | "text" | "recommended_reason";

/** 書く欄。`free` は、空にして消せる */
export const FIELDS: Record<Kind, { key: Words; name: string; free: boolean; rows: number }[]> = {
  goal: [
    { key: "title", name: "題", free: false, rows: 1 }, { key: "summary", name: "要約", free: true, rows: 1 }, { key: "outcome", name: "目標の状態", free: true, rows: 3 },
    { key: "scope", name: "範囲", free: true, rows: 2 }, { key: "out_of_scope", name: "範囲の外", free: true, rows: 2 },
  ],
  task: [
    { key: "title", name: "題", free: false, rows: 1 }, { key: "summary", name: "要約", free: true, rows: 1 }, { key: "purpose", name: "目的", free: true, rows: 3 },
    { key: "scope", name: "範囲", free: true, rows: 2 }, { key: "out_of_scope", name: "範囲の外", free: true, rows: 2 }, { key: "integrate_into", name: "取り込み先", free: true, rows: 1 },
  ],
  question: [
    { key: "title", name: "題", free: false, rows: 1 }, { key: "text", name: "本文", free: false, rows: 4 }, { key: "summary", name: "要約", free: true, rows: 1 },
    { key: "recommended_reason", name: "推奨のわけ", free: true, rows: 2 },
  ],
};
export const LINES_NAME: Record<Kind, string> = { goal: "達成の条件（1行に一つ）", task: "受入の条件（1行に一つ）", question: "選択肢（1行に一つ）" };

/** 直す前の中身 */
export interface Shown {
  title: string; summary?: string | null;
  detail?: {
    purpose?: string | null; outcome?: string | null; scope?: string | null; out_of_scope?: string | null; integrate_into?: string | null; text?: string | null; recommended_reason?: string | null;
    conditions?: { id: string; text: string | null }[]; criteria?: { id: string; text: string | null; requires?: string[] }[];
    options?: { no: number; label: string; text?: string | null }[]; recommended?: number | null; assignee?: string | null;
  };
}

type Line = { id?: string; text?: string | null; label?: string; requires?: string[] };
const rowsOf = (kind: Kind, item?: Shown): Line[] => (kind === "goal" ? item?.detail?.criteria : kind === "task" ? item?.detail?.conditions : item?.detail?.options) ?? [];
const textOf = (kind: Kind, row: Line) => (kind === "question" ? row.label : row.text);

/** 読めない行か、改行を含む行があると、行の欄で直すと壊れる */
export const lockedLines = (kind: Kind, item: Shown) => rowsOf(kind, item).some((row) => typeof textOf(kind, row) !== "string" || textOf(kind, row)!.includes("\n"));

export function formOf(kind: Kind, item?: Shown): Form {
  const d = item?.detail ?? {};
  return {
    title: item?.title ?? "", summary: item?.summary ?? "", purpose: d.purpose ?? "", outcome: d.outcome ?? "", scope: d.scope ?? "", out_of_scope: d.out_of_scope ?? "",
    integrate_into: d.integrate_into ?? "", text: d.text ?? "", recommended_reason: d.recommended_reason ?? "",
    lines: rowsOf(kind, item).map((row) => textOf(kind, row) ?? "").join("\n"),
    recommended: d.recommended ? String(d.recommended) : "", assignee: d.assignee ?? "", goal: "", to: "", ready: false,
  };
}

const split = (lines: string) => lines.split("\n").map((line) => line.trim()).filter(Boolean);
/** 送る形の行。変えていない行は、番号と中身を残す */
function linesInput(kind: Kind, lines: string[], item?: Shown): unknown[] {
  if (kind === "task") return lines;
  const before = rowsOf(kind, item);
  return lines.map((line) => {
    const same = before.find((row) => textOf(kind, row) === line);
    if (kind === "question") return same && "text" in same && same.text ? { label: line, text: same.text } : { label: line };
    return same?.id ? { id: same.id, text: line, ...(same.requires?.length ? { requires: same.requires } : {}) } : { text: line };
  });
}
const LINES_KEY: Record<Kind, string> = { goal: "criteria", task: "conditions", question: "options" };

/** 推奨の番号。選択肢の中になければ `undefined` */
const numbered = (recommended: string, lines: string[]) => (/^[1-9]\d*$/.test(recommended) && Number(recommended) <= lines.length ? Number(recommended) : undefined);

/** 直した項目だけ。何も直していないか、送れない形なら `null` */
export function inputOfEdit(kind: Kind, before: Form, now: Form, item: Shown): Record<string, unknown> | null {
  const out: Record<string, unknown> = {};
  for (const { key, free } of FIELDS[kind]) {
    if (now[key] === before[key]) continue;
    if (!free && !now[key].trim()) return null;
    out[key] = now[key];
  }
  const lines = split(now.lines);
  if (!lockedLines(kind, item) && lines.join("\n") !== split(before.lines).join("\n")) out[LINES_KEY[kind]] = linesInput(kind, lines, item);
  if (kind !== "question" && now.assignee !== before.assignee && now.assignee) out.assignee = now.assignee;
  if (kind === "question" && now.recommended !== before.recommended) {
    const number = numbered(now.recommended, lines);
    if (number === undefined) return null;
    out.recommended = number;
  }
  return Object.keys(out).length ? out : null;
}

/** 新しく作るときの中身。要るものが欠けていれば `null` */
export function inputOfNew(kind: Kind, form: Form): Record<string, unknown> | null {
  const out: Record<string, unknown> = kind === "question" ? { kind: "decide" } : {};
  for (const { key, free } of FIELDS[kind]) {
    if (form[key].trim()) out[key] = form[key];
    else if (!free) return null;
  }
  const lines = split(form.lines);
  if (lines.length) out[LINES_KEY[kind]] = linesInput(kind, lines);
  if (kind === "task") {
    if (form.assignee) out.assignee = form.assignee;
    if (form.goal) out.goals = [form.goal];
    if (form.ready) out.ready = true;
  }
  if (kind === "goal" && form.assignee) out.assignee = form.assignee;
  if (kind === "question") {
    if (form.to) out.to = form.to;
    if (form.goal) out.links = [form.goal];
    const number = numbered(form.recommended, lines);
    if (number !== undefined) out.recommended = number;
  }
  return out;
}

const GIVABLE: Record<string, string[]> = { goal: ["plan", "manage", "achieve", "answer"], task: ["plan", "accept", "manage", "answer"] };
export const givable = (kind: string) => GIVABLE[kind] ?? [];
/** 初めの組。受入は作業だけ */
export const presets = (kind: string): [string, string[]][] =>
  kind === "task" ? [["進め方を任せる", ["plan"]], ["進め方と受入を任せる", ["plan", "accept"]]] : kind === "goal" ? [["進め方を任せる", ["plan"]]] : [];

export interface Ai { all: string; except?: Record<string, string> }
export interface Reach { ai: Ai; external: string }
export const allows = (ai: Ai, provider: string) => (ai.except?.[provider] ?? ai.all) === "allow";
/** 選んだとおりの値。ほかのAIと違う所だけを `except` に書く */
export function aiFrom(chosen: Record<string, boolean>, other: boolean): Ai {
  const all = other ? "allow" : "deny";
  const except = Object.fromEntries(Object.entries(chosen).filter(([, on]) => on !== other).map(([name, on]) => [name, on ? "allow" : "deny"]));
  return Object.keys(except).length || other ? { all, except } : { all };
}
export const sameAi = (a: Ai, b: Ai) => {
  const names = new Set([...Object.keys(a.except ?? {}), ...Object.keys(b.except ?? {})]);
  return a.all === b.all && [...names].every((name) => allows(a, name) === allows(b, name));
};
export const EXTERNAL: [string, string][] = [["none", "外に公開しない"], ["limited", "限られた相手に公開してよい"], ["public", "外に公開してよい"]];
/** 新しく送れるようになる先の言葉 */
export const opensWords = (opens: string[]) => opens.map((one) => (one === "external" ? "外への公開" : one === "other" ? "これから増えるAI" : one)).join("、");

export function visibilityInput(before: Reach, now: Reach, linked: boolean, reason: string): Record<string, unknown> | null {
  const out: Record<string, unknown> = {};
  if (!sameAi(before.ai, now.ai)) out.ai = now.ai;
  if (before.external !== now.external) out.external = now.external;
  if (!Object.keys(out).length) return null;
  if (linked) out.linked = true;
  if (reason.trim()) out.reason = reason;
  return out;
}

/** 送った操作の結果の言葉。「あなたの番」の言葉を使い、ここの操作の名前に替える */
export const jobWords = (one: Decision) => decisionWords(one).replace(one.what, WAYS[one.what as Way]?.[0] ?? one.what);

/** この対象に次の操作を出さないわけ。なければ `null`。`decided` は新しい順 */
export function heldWords(decided: Decision[], ref: string): string | null {
  const same = decided.filter((one) => base(one.ref) === base(ref));
  const pending = same.find((one) => one.state === "pending");
  if (pending) return `${jobWords(pending)}。結果が分かるまで、次の操作は出さない。`;
  return same.some((one) => one.state === "missing") ? "控えから戻った判断が、まだ残っている。「あなたの番」で送り直すか、送らないかを選ぶまで、次の操作は出さない。" : null;
}
