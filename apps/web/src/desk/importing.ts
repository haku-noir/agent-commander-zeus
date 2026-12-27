// 「初めの登録」の一覧のファイル（docs/DETAIL.md 10章）。読んで、行ごとに、当たるリポジトリの今の設定と比べる。
import { audienceWords, policyWords } from "./words.ts";

export interface Row { line: number; path: string; name?: string; audience?: string; push_policy?: string; push_refs?: string[] }
export interface Setting { audience: string | null; push_policy: string | null; push_refs: string[] | null }
export interface Known extends Setting { id: string; frozen_at: string | null }
/** 登録の前に、サーバーが調べたもの */
export interface Looked { path: string; name: string; git: boolean; roots: string[]; workspace: string | null; repositories: Known[] }

export const UNSET: Setting = { audience: null, push_policy: null, push_refs: null };

const VALUES: Record<string, string[]> = { audience: ["public", "private", "local"], push_policy: ["confirm", "listed", "deny"] };
const KEYS = ["path", "name", "audience", "push_policy", "push_refs"];

const isObject = (one: unknown): one is Record<string, unknown> => typeof one === "object" && one !== null && !Array.isArray(one);
const unknown = (of: object, known: string[]) => Object.keys(of).filter((key) => !known.includes(key)).join("、");

function readRow(one: unknown, line: number): Row | string {
  const at = `${line}件目`;
  if (!isObject(one)) return `${at}が、項目の組ではない`;
  const extra = unknown(one, KEYS);
  if (extra) return `${at}に、知らない項目がある：${extra}`;
  if (typeof one.path !== "string" || !one.path.trim()) return `${at}の path が、書かれていない`;
  if (one.name !== undefined && typeof one.name !== "string") return `${at}の name が、文字ではない`;
  for (const [key, values] of Object.entries(VALUES)) {
    if (one[key] !== undefined && !values.includes(one[key] as string)) return `${at}の ${key} が、知らない値：${String(one[key])}`;
  }
  const refs = one.push_refs;
  if (refs !== undefined && !(Array.isArray(refs) && refs.every((name) => typeof name === "string"))) return `${at}の push_refs が、文字の並びではない`;
  return { line, ...one } as Row;
}

/** 読めなければ、わけ。知らない項目か値が一つでもあれば、何も読み込まない */
export function readList(text: string): Row[] | string {
  let file: unknown;
  try {
    file = JSON.parse(text.replace(/^\uFEFF/, ""));
  } catch {
    return "JSONとして読めない";
  }
  if (!isObject(file) || !Array.isArray(file.repositories)) return "{ \"repositories\": [ … ] } の形ではない";
  const extra = unknown(file, ["repositories"]);
  if (extra) return `知らない項目がある：${extra}`;
  const rows: Row[] = [];
  for (const [at, one] of file.repositories.entries()) {
    const row = readRow(one, at + 1);
    if (typeof row === "string") return row;
    rows.push(row);
  }
  return rows.length ? rows : "1件もない";
}

/** 大きいほど厳しい。決めていなければ、確認すれば可と同じ */
const STRICT: Record<string, number> = { confirm: 1, listed: 2, deny: 3 };

export const addedRefs = (now: Setting, to: string, refs: string[] = []) =>
  now.push_policy === "listed" && to === "listed" ? refs.filter((one) => !now.push_refs?.includes(one)) : [];

export const policyLoosens = (now: Setting, to: string, refs?: string[]) =>
  STRICT[to] < STRICT[now.push_policy ?? "confirm"] || addedRefs(now, to, refs).length > 0;

/** 行に書いた値で、今の設定が変わるか */
export const differs = (now: Setting, row: Row) =>
  (row.audience !== undefined && row.audience !== now.audience) ||
  (row.push_policy !== undefined && (row.push_policy !== now.push_policy || JSON.stringify(row.push_refs ?? null) !== JSON.stringify(now.push_refs)));

export const settings = (row: Row) => JSON.stringify([row.audience, row.push_policy, row.push_refs]);
const hasSettings = (row: Row) => row.audience !== undefined || row.push_policy !== undefined;

function loosened(now: Setting, row: Row): string[] {
  const all: string[] = [];
  // 非公開にすると、まとめての許しを選べて、検査で見つかったものに印を付けずに許せる
  if (row.audience === "private" && now.audience !== "private") all.push(`公開の区分が「${audienceWords(now.audience)}」から「非公開」になる`);
  if (row.push_policy !== undefined && policyLoosens(now, row.push_policy, row.push_refs)) {
    const more = addedRefs(now, row.push_policy, row.push_refs).join("、");
    all.push(`pushの方針が「${policyWords(now.push_policy)}」から「${policyWords(row.push_policy)}」になる${more && `（${more} を足す）`}`);
  }
  return all;
}

/** その行が、そのままでは保存できないわけ */
function wrong(row: Row, found: Looked): string | undefined {
  if (row.push_policy === "listed" && !row.push_refs?.length) return "listed には、push_refs が要る";
  if (row.push_refs !== undefined && row.push_policy !== "listed") return "push_refs は、push_policy が listed のときだけ書く";
  if (row.push_refs?.some((one) => !one.startsWith("refs/"))) return "push_refs は、refs/heads/main のように、名前の全体で書く";
  const local = row.audience === "local" || (row.audience === undefined && found.repositories.some((one) => one.audience === "local"));
  if (local && row.push_policy !== undefined && row.push_policy !== "deny") return "「このPCだけ」は、pushを禁止にする。push_policy は、書かないか deny にする";
  if (!found.git && hasSettings(row)) return "Gitではないフォルダには、区分と方針を付けられない";
  return undefined;
}

export interface Judged {
  row: Row;
  found: Looked | null;
  error?: string;
  /** 緩む所。もう登録してあるリポジトリについてだけ */
  loosens: string[];
  /** 区分か方針が変わる */
  changes: boolean;
}

/** `found` は、行ごとに調べたもの。調べられなければ、そのわけ */
export function judge(rows: Row[], found: (Looked | string)[]): Judged[] {
  const judged = rows.map((row, at): Judged => {
    const one = found[at];
    if (typeof one === "string") return { row, found: null, error: one, loosens: [], changes: false };
    const loosens = [...new Set(one.repositories.flatMap((now) => loosened(now, row)))];
    const changes = one.repositories.length ? one.repositories.some((now) => differs(now, row)) : differs(UNSET, row);
    return { row, found: one, error: wrong(row, one), loosens, changes };
  });
  // 同じリポジトリに、違う値を続けて書くと、後の行が勝つ。どちらも保存しない
  const marks = (one: Looked) => [...one.roots, ...one.repositories.map((known) => known.id)];
  const clashes = judged.map((one) => judged.filter((other) =>
    other !== one && one.found && other.found && hasSettings(one.row) && hasSettings(other.row) &&
    settings(one.row) !== settings(other.row) && marks(one.found).some((mark) => marks(other.found!).includes(mark)),
  ));
  return judged.map((one, at) => clashes[at].length && !one.error
    ? { ...one, error: `${clashes[at].map((other) => `${other.row.line}件目`).join("、")}と同じリポジトリで、値が違う` }
    : one);
}
