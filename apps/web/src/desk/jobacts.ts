// 「仕事」から変える操作の決まり。どの様子で何ができるか、何を送るか。画面の部品から離してあり、単独で試験する。
import { type Decision, base, decisionWords } from "./inbox.ts";
import type { Kind } from "./jobs.ts";
import { WAYS, type Way } from "./ways.ts";
import { aiName } from "./words.ts";

export { WAYS, type Way };


const WAYS_OF: Record<Kind, Record<string, Way[]>> = {
  goal: { candidate: ["goal.edit", "goal.start", "goal.abandon"], active: ["goal.edit", "goal.assess", "goal.abandon"], achieved: ["goal.reopen"], abandoned: ["goal.reopen"] },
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
  /** 推奨の番号。`null` は欄に触れていない（前に推奨した選択肢の、今の番号） */
  recommended: string | null;
  assignee: string; goal: string; to: string; ready: boolean;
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

/** 目標の達成の条件と、今の評価 */
export interface Criterion {
  id: string; text: string | null; requires?: string[]; result?: string | null; note?: string | null; evidence?: string[];
  assessed_by?: string | null; proxy?: string | null; recorded_by?: string | null;
}

/** 直す前の中身 */
export interface Shown {
  title: string; summary?: string | null;
  detail?: {
    purpose?: string | null; outcome?: string | null; scope?: string | null; out_of_scope?: string | null; integrate_into?: string | null; text?: string | null; recommended_reason?: string | null;
    conditions?: { id: string; text: string | null }[]; criteria?: Criterion[];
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
    recommended: null, assignee: d.assignee ?? "", goal: "", to: "", ready: false,
  };
}

const split = (lines: string) => lines.split("\n").map((line) => line.trim()).filter(Boolean);
const textsOf = (kind: Kind, item?: Shown) => rowsOf(kind, item).map((row) => (textOf(kind, row) ?? "").trim());
/** 今の欄の行。欄で直せないときは、前のまま */
const linesOf = (kind: Kind, form: Form, item?: Shown) => (item && lockedLines(kind, item) ? textsOf(kind, item) : split(form.lines));

/** 各行が、前の何番目の行か。新しい行は `undefined`。
 *  文の同じ行を先に結び（同じ位置を先に）、残りは、同じ位置の、まだ結ばれていない行の書き直しとみなす */
function matched(before: string[], lines: string[]): (number | undefined)[] {
  const from: (number | undefined)[] = lines.map(() => undefined);
  const used = new Set<number>();
  const tie = (at: (line: string, i: number) => number) => lines.forEach((line, i) => {
    const found = from[i] === undefined ? at(line, i) : -1;
    if (found >= 0 && found < before.length && !used.has(found)) (from[i] = found), used.add(found);
  });
  tie((line, i) => (before[i] === line ? i : -1));
  tie((line) => before.findIndex((text, at) => text === line && !used.has(at)));
  tie((_, i) => i);
  return from;
}

/** 送る形の行。前の行は、番号と中身を残す */
function linesInput(kind: Kind, lines: string[], item?: Shown): unknown[] {
  if (kind === "task") return lines;
  const rows = rowsOf(kind, item);
  const from = matched(textsOf(kind, item), lines);
  return lines.map((line, i) => {
    const row = from[i] === undefined ? undefined : rows[from[i]!];
    if (kind === "question") return row && "text" in row && row.text ? { label: line, text: row.text } : { label: line };
    // `requires` は書かない。WMHは、番号の同じ条件に結んだ目標を、そのまま残す（ここで見えないものも）
    return row?.id ? { id: row.id, text: line } : { text: line };
  });
}
const LINES_KEY: Record<Kind, string> = { goal: "criteria", task: "conditions", question: "options" };
const linesChanged = (before: Form, now: Form) => split(now.lines).join("\n") !== split(before.lines).join("\n");

/** 行を直すと起きること。`refs` は、一緒に残るか外れる目標 */
export function lineNotes(kind: Kind, before: Form, now: Form, item: Shown): { words: string; refs: string[] }[] {
  if (kind === "task" || lockedLines(kind, item) || !linesChanged(before, now)) return [];
  const rows = rowsOf(kind, item);
  const texts = textsOf(kind, item);
  const lines = split(now.lines);
  const from = matched(texts, lines);
  const notes: { words: string; refs: string[] }[] = [];
  lines.forEach((line, i) => {
    const at = from[i];
    if (at === undefined || texts[at] === line) return;
    const row = rows[at]!;
    const refs = row.requires ?? [];
    const kept = kind === "goal" ? refs.length && `結んだ目標${refs.length}件は、そのまま付く` : "text" in row && row.text && "説明は、そのまま付く";
    if (kept) notes.push({ words: `「${texts[at]}」は「${line}」に書き直す。${kept}`, refs });
  });
  rows.forEach((row, at) => {
    const refs = row.requires ?? [];
    if (refs.length && !from.includes(at)) notes.push({ words: `「${texts[at]}」を消すと、この条件に結んだ目標${refs.length}件も外れる`, refs });
  });
  return notes;
}

/** 推奨の欄に出す番号で、そのまま送る番号。欄に触れていなければ、前に推奨した行の、今の番号（なくなっていれば空） */
export function recommendedOf(form: Form, item?: Shown): string {
  if (form.recommended !== null) return form.recommended;
  const had = item?.detail?.recommended;
  if (!had) return "";
  const at = matched(textsOf("question", item), linesOf("question", form, item)).indexOf(had - 1);
  return at < 0 ? "" : String(at + 1);
}

/** 推奨の番号が指す選択肢。なければ `undefined` */
export function recommendedLine(form: Form, item?: Shown): string | undefined {
  const number = recommendedOf(form, item);
  return /^[1-9]\d*$/.test(number) ? linesOf("question", form, item)[Number(number) - 1] : undefined;
}

/** 推奨の番号が、このままでは送れないわけ。送れるなら `null` */
export function recommendedTrouble(form: Form, item?: Shown): string | null {
  const number = recommendedOf(form, item);
  const count = linesOf("question", form, item).length;
  if (number) {
    if (recommendedLine(form, item) !== undefined) return null;
    return count ? `推奨の番号は、1から${count}までの数字で書く。` : "選択肢がないので、推奨の番号は書けない。";
  }
  // 選択肢をすべて消すと、推奨もなくなる
  const had = item?.detail?.recommended;
  if (!had || !count) return null;
  return form.recommended === null ? `推奨していた「${textsOf("question", item)[had - 1]}」がなくなった。推奨の番号を選び直す。` : "推奨は外せない。どれかの番号を書く。";
}

/** 直した項目だけ。何も直していないか、送れない形なら `null` */
export function inputOfEdit(kind: Kind, before: Form, now: Form, item: Shown): Record<string, unknown> | null {
  const out: Record<string, unknown> = {};
  for (const { key, free } of FIELDS[kind]) {
    if (now[key] === before[key]) continue;
    if (!free && !now[key].trim()) return null;
    out[key] = now[key];
  }
  const rewritten = !lockedLines(kind, item) && linesChanged(before, now);
  if (rewritten) out[LINES_KEY[kind]] = linesInput(kind, split(now.lines), item);
  // `null` は、担当を外す
  if (kind !== "question" && now.assignee !== before.assignee) out.assignee = now.assignee || null;
  if (kind === "question") {
    if (recommendedTrouble(now, item)) return null;
    const number = Number(recommendedOf(now, item));
    // 選択肢を変えたら、番号が同じでも渡し直す（WMHは、渡し直さないと断る）
    if (number && (rewritten || number !== item.detail?.recommended)) out.recommended = number;
  }
  return Object.keys(out).length ? out : null;
}

/** 新しく作るときの中身。要るものが欠けているか、送れない形なら `null` */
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
    if (recommendedTrouble(form)) return null;
    const number = Number(recommendedOf(form));
    if (number) out.recommended = number;
  }
  return out;
}

/** 条件の評価の欄。`evidence`（1行に一つ）と `note` は、触れていなければ前の値。評価は、毎回選んでもらう */
export interface Judging { criterion: string; result: string; evidence?: string; note?: string }
export const NOT_JUDGING: Judging = { criterion: "", result: "" };
export const judgingNow = (typed: Judging, of?: Criterion) => ({ evidence: typed.evidence ?? (of?.evidence ?? []).join("\n"), note: typed.note ?? of?.note ?? "" });
/** 根拠の欄に、参照を足すか外す */
export const withRef = (lines: string, ref: string, on: boolean) => [...split(lines).filter((one) => one !== ref), ...(on ? [ref] : [])].join("\n");

/** このままでは送れないわけ。子の目標がある条件は、根拠を省ける */
export const assessTrouble = (typed: Judging, of?: Criterion) =>
  typed.result === "met" && !of?.requires?.length && !split(judgingNow(typed, of).evidence).length ? "「満たした」には、根拠が要る。" : null;

export function inputOfAssess(typed: Judging, of?: Criterion): Record<string, unknown> | null {
  if (!of || !typed.result || assessTrouble(typed, of)) return null;
  const { evidence, note } = judgingNow(typed, of);
  const refs = [...new Set(split(evidence))];
  return { criterion: of.id, result: typed.result, ...(refs.length ? { evidence: refs } : {}), ...(note.trim() ? { note } : {}) };
}

const GIVABLE: Record<string, string[]> = { goal: ["plan", "manage", "achieve", "answer"], task: ["plan", "accept", "manage", "answer"] };
export const givable = (kind: string) => GIVABLE[kind] ?? [];
/** 初めの組。受入は作業だけ */
export const presets = (kind: string): [string, string[]][] =>
  kind === "task" ? [["進め方を任せる", ["plan"]], ["進め方と受入を任せる", ["plan", "accept"]]] : kind === "goal" ? [["進め方を任せる", ["plan"]]] : [];

export interface Ai { all: string; except?: Record<string, string> }
export interface Reach { ai: Ai; external: string }
export const allows = (ai: Ai, provider: string) => (ai.except?.[provider] ?? ai.all) === "allow";
/** この画面の知らないAIの指定 */
export const unknownAi = (value: Ai, known: string[]) => Object.entries(value.except ?? {}).filter(([name]) => !known.includes(name));
/** 選んだとおりの値。ほかのAIと違う所だけを `except` に書く。知らないAIの指定は、そのまま残す */
export function aiFrom(chosen: Record<string, boolean>, other: boolean, before: Ai): Ai {
  const all = other ? "allow" : "deny";
  const picked = Object.entries(chosen).filter(([, on]) => on !== other).map(([name, on]) => [name, on ? "allow" : "deny"]);
  const except = Object.fromEntries([...unknownAi(before, Object.keys(chosen)), ...picked]);
  return Object.keys(except).length || other ? { all, except } : { all };
}
export const sameAi = (a: Ai, b: Ai) => {
  const names = new Set([...Object.keys(a.except ?? {}), ...Object.keys(b.except ?? {})]);
  return a.all === b.all && [...names].every((name) => allows(a, name) === allows(b, name));
};
export const EXTERNAL: [string, string][] = [["none", "外に公開しない"], ["limited", "限られた相手に公開してよい"], ["public", "外に公開してよい"]];
/** 新しく送れるようになる先の言葉 */
export const opensWords = (opens: string[]) => opens.map((one) => (one === "external" ? "外への公開" : one === "other" ? "これから増えるAI" : aiName(one))).join("、");

export function visibilityInput(before: Reach, now: Reach, linked: boolean, reason: string): Record<string, unknown> | null {
  const out: Record<string, unknown> = {};
  if (!sameAi(before.ai, now.ai)) out.ai = now.ai;
  if (before.external !== now.external) out.external = now.external;
  if (!Object.keys(out).length) return null;
  if (linked) out.linked = true;
  if (reason.trim()) out.reason = reason;
  return out;
}

/** この対象に次の操作を出さないわけ。なければ `null`。`decided` は新しい順 */
export function heldWords(decided: Decision[], ref: string): string | null {
  const same = decided.filter((one) => base(one.ref) === base(ref));
  const pending = same.find((one) => one.state === "pending");
  if (pending) return `${decisionWords(pending)}。結果が分かるまで、次の操作は出さない。`;
  return same.some((one) => one.state === "missing") ? "控えから戻った判断が、まだ残っている。「あなたの番」で送り直すか、送らないかを選ぶまで、次の操作は出さない。" : null;
}
