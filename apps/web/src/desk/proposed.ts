// 変更案の「変わる所」の出し方（KBPの `proposal show` の `changes`）。画面の部品から離してあり、単独で試験する。
import { marks } from "./inbox.ts";
import { aiName } from "./words.ts";

export interface Change { field: string; before: unknown; after: unknown }

const FIELDS: Record<string, string> = {
  kind: "種類", title: "題", summary: "要点", body: "本文", state: "状態", support: "裏付け", impact: "影響", env_note: "環境の条件",
  works: "作業の種類", topics: "対象の語", words: "同義語", cues: "場面の語", basis: "本文の元", applies_when: "当てはまる場面",
  not_when: "当てはまらない場面", exceptions: "例外", checked_scope: "確認範囲と欠落", replaced_by: "置き換える先",
  evidence: "根拠リンク", relations: "知識の関係", examples: "照合例", ai: "AIに送る範囲", external: "外への公開",
};
const WORKS: Record<string, string> = {
  research: "調査", design: "設計", build: "実装", fix: "修正", improve: "改良", test: "試験", measure: "計測",
  review: "レビュー", migrate: "移行", configure: "設定", release: "公開", operate: "運用", write: "執筆", produce: "制作",
};
/** 決まった値を持つ項目の言葉 */
const VALUES: Record<string, Record<string, string>> = {
  kind: { finding: "知見", method: "方法" },
  state: { current: "有効", superseded: "置き換えた", retired: "廃止" },
  support: { hypothesis: "仮説", confirmed: "確認済み", refuted: "反証あり" },
  impact: { high: "大", normal: "通常" },
  external: { none: "外に公開しない", limited: "公開は限られる", public: "外に公開してよい" },
};
const ROLES: Record<string, string> = { origin: "由来", support: "裏付け", counter: "反例", case: "事例", applied: "適用結果" };
const DEPTHS: Record<string, string> = { checked: "原文と照合", secondary: "二次資料", summary: "要約だけ", unchecked: "未照合" };
const RELATIONS: Record<string, string> = { premise: "前提", general: "一般化", exception: "例外", conflict: "矛盾", supersedes: "置き換え" };
const SIDES: Record<string, string> = { show: "出るべき作業", hide: "出るべきでない作業" };

export const fieldName = (field: string) => FIELDS[field] ?? field;

/** 前と後の見出し。足すものと外すものを並べる項目は、そう書く */
export const sideNames = (field: string): [string, string] =>
  field === "evidence" || field === "relations" || field === "examples" ? ["取り消すもの", "足すもの"]
    : field === "words" ? ["外す語", "足す語"] : ["前", "後"];

type Entry = Record<string, unknown>;
const named = (of: unknown, names: Record<string, string>) => (typeof of === "string" ? names[of] ?? of : String(of));
const isAi = (of: unknown): of is { all: string; except?: Record<string, string> } =>
  typeof of === "object" && of !== null && typeof (of as Entry).all === "string";

/** 並びの1件。形が分からなければ、そのまま返す */
function entry(field: string, one: unknown): unknown {
  if (typeof one !== "object" || one === null) return one ?? "（示せない）";
  const { ref, role, depth, reason, kind, text, topic, work, add, remove } = one as Entry;
  const to = ref ?? "（示せない）";
  if (field === "evidence" && "ref" in one) return `${role ? `${named(role, ROLES)}：` : ""}${to}${depth ? `（${named(depth, DEPTHS)}）` : ""}${reason ? `　${reason}` : ""}`;
  if (field === "relations" && "ref" in one) return `${named(kind, RELATIONS)}：${to}`;
  if (field === "examples" && "text" in one) return `${named(kind, SIDES)}：${text}`;
  const all = add ?? remove;
  if (field === "words" && Array.isArray(all)) return `${topic ?? named(work, WORKS)}（${all.join("、")}）`;
  return one;
}

/** 前か後の中身。文章ごとに分けて返す。知らない項目は、そのまま */
export function texts(field: string, value: unknown): unknown[] {
  if (value === null || value === undefined || value === "" || (Array.isArray(value) && !value.length)) return ["（なし）"];
  if (field === "ai" && isAi(value)) return [marks({ ai: value }).join("、") || "どのAIにも送ってよい"];
  if (Object.hasOwn(VALUES, field)) return [named(value, VALUES[field])];
  if (!Array.isArray(value)) return [value];
  if (field === "works") return [value.map((one) => named(one, WORKS)).join("、")];
  if (field === "topics" || field === "cues") return [value.join("、")];
  return value.map((one) => entry(field, one));
}

const REACH = ["none", "limited", "public"];

/** 送れる相手が増える、公開が広がる。緩める変更は、目立つ所に出す */
export function loosened(changes: Change[]): string[] {
  const out: string[] = [];
  for (const { field, before, after } of changes) {
    if (field === "ai" && isAi(before) && isAi(after)) {
      const names = Object.keys({ ...before.except, ...after.except });
      const sent = (of: typeof before, name: string) => (of.except?.[name] ?? of.all) === "allow";
      const more = names.filter((name) => !sent(before, name) && sent(after, name)).map(aiName);
      // 名前を挙げていないプロバイダ
      if (before.all === "deny" && after.all === "allow") more.push(names.length ? "ほかのAI" : "すべてのAI");
      if (more.length) out.push(`送れる相手が増える：${more.join("、")}`);
    }
    if (field === "external" && REACH.indexOf(String(before)) >= 0 && REACH.indexOf(String(after)) > REACH.indexOf(String(before)))
      out.push(`公開が広がる（${texts(field, before)[0]} → ${texts(field, after)[0]}）`);
  }
  return out;
}
