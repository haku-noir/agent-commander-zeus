// 「あなたの番」のWMHとKBPの分の決まり（docs/DETAIL.md 12章）。画面の部品から離してあり、単独で試験する。
import { aiName } from "./words.ts";

export type Product = "wmh" | "kbp";
export const PRODUCTS: Product[] = ["wmh", "kbp"];
export const PRODUCT_NAMES: Record<Product, string> = { wmh: "WMH", kbp: "KBP" };

/** `inbox` の1件。製品の形のまま */
export interface Turn {
  kind: string; ref: string; rev: number; title: string; summary?: string | null; since: string;
  person_only?: boolean; target_changed?: boolean; own_result?: boolean; old_version?: boolean; why_text?: string;
  /** 代理の記録だけ */
  record?: string; judgment?: string; by_author?: boolean;
}

export interface Decision {
  op: string; product: Product; what: string; ref: string; state: string; code: string | null; message: string | null; trouble: string | null; at: string;
  record?: string | null; expect?: number | null; input?: Record<string, unknown> | null;
  warnings?: { code: string; message: string; ref?: string | null; next?: string | null }[] | null;
}

/** `read` のときだけ `items` がある。空なら、本当にない */
export interface Turns {
  product: Product; state: "read" | "unavailable" | "unlinked"; why: string | null; items: Turn[] | null;
  last: { at: string; items: Turn[] } | null; sending: Decision[];
}

export type Inbox = Partial<Record<Product, Turns>>;

/** 版を外した参照。版が違っても、同じ対象 */
export const base = (ref: string) => ref.split("@")[0];

/** 件数。読めていないつないだ製品があれば、`?` を付ける。0と見せない */
export function turnCount(others: number, inbox: Inbox, connected: Partial<Record<Product, boolean>>): string {
  let count = others;
  let unknown = false;
  for (const product of PRODUCTS) {
    const read = inbox[product];
    if (read?.state === "read") count += read.items!.length;
    else if (connected[product] && read?.state !== "unlinked") unknown = true;
  }
  return `${count || ""}${unknown ? "?" : ""}`;
}

/** 「ありません」と言えるのは、つないだ製品のどれも、読めて空のときだけ */
export const nothingOutside = (inbox: Inbox, connected: Partial<Record<Product, boolean>>) =>
  PRODUCTS.every((product) => !connected[product] || inbox[product]?.state === "unlinked" || inbox[product]?.items?.length === 0);

export const oldestTurns = (turns: Turn[]) => [...turns].sort((a, b) => a.since.localeCompare(b.since));

/** 記録の確かめは、同じ対象にいくつもあり得る */
export const turnKey = (turn: Turn & { record?: string }) => (turn.record ? `${base(turn.ref)} ${turn.record}` : base(turn.ref));

const KINDS: Record<string, string> = {
  question_decide: "決める問い", question_answer: "確かめる問い", question_judge: "届いた回答の確定",
  task_review: "報告の受入", goal_judge: "目標の達成", proposal: "変更案", proxy_review: "代理の記録",
};
export const turnWords = (kind: string) => KINDS[kind] ?? kind;

export type Action = "question.conclude" | "question.answer" | "question.defer" | "task.accept" | "task.return" | "goal.achieve" | "proposal.accept" | "proposal.return" | "proposal.reject"
  | "review.confirm" | "review.cancel";

const ACTIONS: Record<string, Action[]> = {
  question_decide: ["question.conclude", "question.answer", "question.defer"],
  question_answer: ["question.answer"],
  question_judge: ["question.conclude"],
  task_review: ["task.accept", "task.return"],
  goal_judge: ["goal.achieve"],
  proposal: ["proposal.accept", "proposal.return", "proposal.reject"],
  proxy_review: ["review.confirm", "review.cancel"],
};
export const actionsOf = (kind: string): Action[] => ACTIONS[kind] ?? [];

/** ボタンの言葉と、送ると起きること */
export const ACTION_WORDS: Record<Action, [string, string]> = {
  "question.conclude": ["答えを確定する", "この問いは、解決になります。"],
  "question.answer": ["回答・質問を返す", "問いを出した側に届きます。問いは、まだ閉じません。"],
  "question.defer": ["先送りする", "条件を書いて、後で決めることにします。"],
  "task.accept": ["受け入れる", "この報告を受け入れ、作業を完了にします。"],
  "task.return": ["差し戻す", "報告を受け入れず、作業を直してもらいます。"],
  "goal.achieve": ["達成にする", "この目標を、達成にします。"],
  "proposal.accept": ["採用する", "知識が、この変更案の形に変わります。"],
  "proposal.return": ["差し戻す", "書いた人に、直してもらいます。"],
  "proposal.reject": ["却下する", "この変更案は、採らずに終わります。"],
  "review.confirm": ["認める", "この記録を、あなたの判断として認めます。"],
  "review.cancel": ["取り消す", "この記録を取り消します。戻せないものがあれば、そう示します。"],
};

export interface Form {
  /** 選んだ選択肢の番号か、文で決める。選ぶまで `null` */
  choice: number | "text" | null;
  text: string;
  kind: "answer" | "counter";
  scope: string;
  condition: string;
  reason: string;
  note: string;
  /** 古い版の報告が、今の条件も満たす */
  meets: boolean;
  /** 対象が新しい版になっていても、答えとして確定する */
  old: boolean;
}
export const EMPTY: Form = { choice: null, text: "", kind: "answer", scope: "", condition: "", reason: "", note: "", meets: false, old: false };

/** 読み直した後の欄。版が変われば、番号の指すものも変わるので、選んだものは残さない。書いた文は残す */
export const reloaded = (form: Form): Form => ({ ...form, choice: null, meets: false, old: false });

export const written = (form: Form) => [form.text, form.scope, form.condition, form.reason, form.note].some((one) => one.trim());

/** 送る中身。要るものが足りなければ `null`。`options` は、見せた選択肢の番号 */
export function inputOf(action: Action, form: Form, turn: Turn, report: string | null, options: number[] = []): Record<string, unknown> | null {
  const [text, scope, condition, reason, note] = [form.text, form.scope, form.condition, form.reason, form.note].map((one) => one.trim());
  const extra = (given: Record<string, unknown>) => Object.fromEntries(Object.entries(given).filter(([, value]) => value));
  switch (action) {
    case "question.conclude": {
      const choice = options.length ? form.choice : "text";
      if (choice === "text" ? !text : choice === null || !options.includes(choice)) return null;
      return { ...(choice === "text" ? { text } : { choice }), ...extra({ scope, for_old_target: form.old }) };
    }
    case "question.answer":
      return text ? { kind: form.kind, text } : null;
    case "question.defer":
      return condition ? { condition, ...extra({ reason }) } : null;
    case "task.accept":
      // 古い版の報告は、今の条件も満たすと示したときだけ
      return report && (!turn.old_version || form.meets) ? { report, ...extra({ meets_current: turn.old_version, note }) } : null;
    case "goal.achieve":
    case "proposal.accept":
      return extra({ note });
    case "review.confirm":
      return turn.record ? { record: turn.record } : null;
    case "review.cancel":
      return turn.record && reason ? { record: turn.record, reason } : null;
    default:
      return reason ? { reason } : null;
  }
}

/** `outside` の返事。`position` は、読んだ時の相手の位置。`null` のままのこともある */
export interface Opened<T> { state: "read" | "unavailable" | "unlinked"; why: string | null; position: string | null; item: T | null }

/** 判断の欄が、開いて読んだもの。`position` は、`item` と同じ返事のもの */
export interface Look<T> { item?: T; report?: T; position?: string | null; failed?: string; gone?: boolean }

/** 行の対象を開く。受入は報告も読み、報告を見せられなければ、受入も差し戻しもさせない */
export async function look<T extends { detail?: { report_in_review?: string | null } }>(open: (ref: string) => Promise<Opened<T>>, row: Turn): Promise<Look<T>> {
  const told = await open(row.ref);
  if (told.state !== "read") return { failed: told.why ?? "つないでいない" };
  const { item, position } = told;
  if (!item) return { gone: true };
  if (row.kind !== "task_review") return { item, position };
  const ref = item.detail?.report_in_review;
  const report = ref ? await open(ref) : null;
  // 位置は、先に読んだ作業の方。二つを読む間に相手が戻っても、気付ける
  return report?.item ? { item, report: report.item, position } : { failed: report?.why ?? "受入を待つ報告がない" };
}

/** 欄で見せたもの（`shown`）か、欄を作った行（`row`）が、今の一覧と違う。違えば、読み直すまで決めさせない */
export function changedSince(shown: { ref: string; rev: number }, row: Turn, now: Turn): boolean {
  const version = (ref: string) => ref.split("@")[1];
  return now.rev !== shown.rev || (version(shown.ref) !== undefined && version(now.ref) !== undefined && version(shown.ref) !== version(now.ref))
    || now.kind !== row.kind || !now.old_version !== !row.old_version || !now.target_changed !== !row.target_changed;
}

/** 終わっていない判断は、同じ対象の、どの行も止める。止めるわけ。なければ `null` */
export function heldBy(sending: Decision[], ref: string): string | null {
  const open = sending.filter((one) => base(one.ref) === base(ref));
  if (open.some((one) => one.state === "pending")) return "前に送った判断の結果がまだ分からないので、次の判断は送れない";
  return open.length ? "控えから戻った判断が、まだ残っている。上で送り直すか、送らないかを選ぶと、次の判断を送れる" : null;
}

/** その行の、いちばん新しい判断。代理の記録は、記録ごと。`decided` は新しい順 */
export const latestFor = (decided: Decision[], ref: string, record?: string) =>
  decided.find((one) => base(one.ref) === base(ref) && (one.record ?? undefined) === record) ?? null;

/** `called` は、送った画面での操作の名前。同じ操作でも、画面ごとにボタンの言葉が違う */
export function decisionWords(one: Decision, called?: string): string {
  const review = one.what.startsWith("review.") ? "代理の記録を" : "";
  const named = called ?? (one.what === "run.settle" ? "試行を「不明」にする" : ACTION_WORDS[one.what as Action]?.[0] ?? one.what);
  const what = review + named;
  const state: Record<string, string> = {
    // 送った直後は、まだ何も失敗していない
    pending: one.trouble ? "結果がまだ分からない。送り直している" : "結果を待っている", done: "行われた", conflict: "見た後に変わっていたので、行われなかった。読み直して、決め直してください",
    refused: "断られた", abandoned: "送らないと決めた",
    missing: one.code === "lost" ? "行われた後に、相手が控えから戻って消えた" : "相手が控えから戻り、行われたか分からない",
  };
  const why = one.state === "pending" ? one.trouble : one.state === "refused" ? one.message : null;
  const words = one.state === "conflict" && one.code === "resync"
    ? `見た後に、${PRODUCT_NAMES[one.product]}が控えから戻ったので、行われなかった。読み直して、決め直してください`
    : state[one.state] ?? one.state;
  return `${what}：${words}${why ? `（${why}）` : ""}`;
}

/** 利用者が読むので隠さないが、送り先に限りがあることは示す */
export function marks(of: { ai?: { all: string; except?: Record<string, string> }; external?: string }): string[] {
  const out: string[] = [];
  if (of.ai) {
    const except = Object.entries(of.ai.except ?? {});
    if (of.ai.all === "deny") {
      const allowed = except.filter(([, value]) => value === "allow").map(([name]) => aiName(name));
      out.push(allowed.length ? `${allowed.join("、")}のほかのAIに送らない` : "どのAIにも送らない");
    } else {
      const denied = except.filter(([, value]) => value === "deny").map(([name]) => aiName(name));
      if (denied.length) out.push(`${denied.join("、")}に送らない`);
    }
  }
  if (of.external === "none") out.push("外に公開しない");
  if (of.external === "limited") out.push("公開は限られる");
  return out;
}
