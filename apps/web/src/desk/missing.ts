// 相手が控えから戻って消えた判断の、見せ方の決まり。画面の部品から離してあり、単独で試験する。
import { type Decision, type Look, type Turn, type Turns, base } from "./inbox.ts";

export const missingFor = (decided: Decision[], product: string) => decided.filter((one) => one.state === "missing" && one.product === product);

const NAMES: Record<string, string> = {
  choice: "選んだ番号", text: "文", reason: "わけ", note: "ひとこと", condition: "条件", scope: "当てはまる範囲", report: "受け入れる報告",
};
const FLAGS: Record<string, string> = { meets_current: "古い版の報告も、今の版の条件を満たす", for_old_target: "前の版についての答えとして確定する" };
const KINDS: Record<string, string> = { answer: "回答", counter: "質問返し" };

/** 送り直すと送られる中身。知らない項目も、そのまま出す */
export function sentLines(input: Record<string, unknown> | null | undefined): string[] {
  if (!input) return [];
  // 代理の記録の確認は、1件の並びで送る。記録の番号と操作は、見出しにある
  const own = Array.isArray(input.items) ? Object.fromEntries(Object.entries(input.items[0] ?? {}).filter(([key]) => key !== "record" && key !== "action")) : input;
  return Object.entries(own).map(([key, value]) => {
    if (FLAGS[key]) return value ? FLAGS[key] : `${FLAGS[key]}：いいえ`;
    const words = key === "kind" ? KINDS[String(value)] ?? String(value) : typeof value === "string" ? value : JSON.stringify(value);
    return `${key === "kind" ? "種類" : NAMES[key] ?? key}：${words}`;
  });
}

/** 送り直せないわけ。送り直せるなら `null` */
export function cannotResend(expect: number | null | undefined, now: { rev: number } | null): string | null {
  if (!now) return "今は対象が見つからないので、送り直せない。";
  // 更新番号を渡さない判断は、番号を比べない
  if (expect !== null && expect !== undefined && now.rev !== expect) return "下した後に版が変わっているので、送り直せない。「送らない」を選んで、決め直してください。";
  return null;
}

/** 消えた代理の確認の記録を、「あなたの番」から探して開く。一覧は、その時に読み直す。読めなければ、「ない」と言わない */
export async function lookReview<T>(list: () => Promise<Turns>, decision: Decision, open: (turn: Turn) => Promise<Look<T>>): Promise<Look<T> & { turn?: Turn }> {
  const now = await list();
  if (now.state !== "read") return { failed: now.why ?? "つないでいない" };
  const turn = (now.items ?? []).find((one) => one.record === decision.record && base(one.ref) === base(decision.ref));
  return turn ? { ...await open(turn), turn } : { gone: true };
}
