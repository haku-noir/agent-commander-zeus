// 「仕事」と「任せる範囲」の画面の、言葉、一覧の読み方、つながりの並べ方。
export type Kind = "goal" | "question" | "task";
export const KINDS: Kind[] = ["goal", "question", "task"];
export const KIND_NAMES: Record<string, string> = {
  goal: "目標", question: "問い", task: "作業", run: "実行", report: "報告", artifact: "成果物", doc: "文書", project: "Project", actor: "担当",
};

/** `wmh:<種類>/<ID>` の種類 */
export const kindOf = (ref: string) => /^wmh:([a-z]+)\//.exec(ref)?.[1] ?? "";

const STATES: Record<string, Record<string, string>> = {
  goal: { candidate: "候補", active: "取り組み中", achieved: "達成", abandoned: "取り下げ" },
  question: { open: "答え待ち", deferred: "保留", resolved: "答えが出た", withdrawn: "取り下げ" },
  task: { draft: "下書き", ready: "依頼できる", in_progress: "進行中", in_review: "受入待ち", done: "完了", cancelled: "中止" },
  run: { running: "実行中", succeeded: "成功", failed: "失敗", interrupted: "中断", unknown: "不明" },
  report: { pending: "受入待ち", accepted: "受け入れた", returned: "差し戻した", corrected: "訂正した", recorded: "記録だけ" },
  artifact: { available: "使える", unverified: "確かめていない", lost: "失われた" },
  doc: { draft: "下書き", current: "今の版", replaced: "置き換えた", rejected: "やめた" },
};
export const stateWords = (ref: string, state: string | null | undefined) => (state ? STATES[kindOf(ref)]?.[state] ?? state : "");

/** 絞り込みの選び。`""` は、終わっていないもの */
export const stateChoices = (kind: Kind): [string, string][] => [["", "終わっていないもの"], ["all", "すべて"], ...Object.entries(STATES[kind]!)];
const OPEN: Record<Kind, string> = { goal: "candidate,active", question: "open,deferred", task: "draft,ready,in_progress,in_review" };

export function listPath(kind: Kind, state: string, goal: string, after: string | null): string {
  const words: Record<string, string> = { kind };
  if (state !== "all") words.state = state || OPEN[kind];
  // WMHが目標で絞れるのは作業だけ。下の目標と子の作業も入れて、隠れたように見せない
  if (goal && kind === "task") Object.assign(words, { goal, depth: "subgoals" });
  if (after) words.after = after;
  return `/api/v1/outside/list?${new URLSearchParams(words)}`;
}

export interface Row { ref: string; title: string; summary?: string | null; state: string; updated_at: string; ai?: { all: string; except?: Record<string, string> }; external?: string; actor_kind?: string }
export interface Page { state: "read" | "unavailable" | "unlinked"; why: string | null; page: { items: Row[]; limited: number; next: string | null } | null }
export type Listed = { state: "read"; items: Row[]; limited: number; next: string | null } | { state: "unavailable" | "unlinked"; why: string | null };

/** 出したい件数まで、続きを足して読む。読み直すときは、前に出していた件数まで読み、読んでいる所を動かさない。一つでも読めなければ、全体を読めないとする */
export async function readPages(fetch: (after: string | null) => Promise<Page>, atLeast: number): Promise<Listed> {
  const items: Row[] = [];
  let after: string | null = null;
  for (;;) {
    const read: Page = await fetch(after);
    if (read.state !== "read" || !read.page) return { state: read.state === "unlinked" ? "unlinked" : "unavailable", why: read.why };
    items.push(...read.page.items);
    const { limited, next } = read.page;
    if (items.length >= atLeast || !next || !limited) return { state: "read", items, limited, next: limited ? next : null };
    after = next;
  }
}

/** 同時に一つだけ行う。行っている間に呼ばれたら、終わってから、もう一度だけ行う。結果を捨てないので、知らせが続いても、いつまでも出ないことがない */
export function oneAtATime(work: () => Promise<void>): () => Promise<void> {
  let running: Promise<void> | null = null;
  let again = false;
  return () => {
    again = true;
    running ??= (async () => {
      while (again) {
        again = false;
        await work();
      }
      running = null;
    })();
    return running;
  };
}

export interface Grant {
  id: string; target: string; right: string; to: string; from: string; may_delegate: boolean; effective: boolean; at: string;
  proxy?: string | null; on_behalf_of?: string | null;
}

const RIGHTS: Record<string, Record<string, string>> = {
  manage: {
    goal: "中身と題とProjectを直す。始める、取り下げる、取り下げたものをやり直す。公開範囲を厳しくする。ほかの記録を結ぶ",
    task: "中身と題とProjectを直す。依頼できるようにする、中止する、やり直す。公開範囲を厳しくする。ほかの記録を結ぶ",
    doc: "文書を改訂する。公開範囲を厳しくする。ほかの記録を結ぶ",
  },
  plan: {
    goal: "作業を起票して目標に結ぶ。担当を決める。条件を評価する",
    task: "子の作業を起票する。担当を決める。順番と待ちを決める。止まった実行を締める。成果物を取り込み済みにする",
  },
  accept: { task: "結果を受け入れる、差し戻す。受け入れを訂正する。成果物を取り込み済みにする" },
  achieve: { goal: "条件を評価する。達成を確定する。達成を取り消してやり直す" },
  answer: {
    goal: "任せた人に宛てた「決める問い」を、代わりに確定する、保留にする、再開する（この目標か、下の作業に結んだもの）",
    task: "任せた人に宛てた「決める問い」を、代わりに確定する、保留にする、再開する（この作業か、下の作業に結んだもの）",
  },
  "own-results": {
    goal: "自分で出した結果を、自分で受け入れる（受け入れることも任せているとき）",
    task: "自分で出した結果を、自分で受け入れる（受け入れることも任せているとき）",
  },
};
/** できることは、記号でなく文で */
export const canWords = (right: string, target: string) => RIGHTS[right]?.[kindOf(target)] ?? `この画面が知らない権利（${right}）`;

const PROXY: Record<string, string> = { unreviewed: "代理の記録（まだ確かめていない）", confirmed: "代理の記録（確かめた）", rejected: "代理の記録（取り消した）" };
export const proxyWords = (proxy: string | null | undefined) => (proxy ? PROXY[proxy] ?? "代理の記録" : "");

/** 担当ごと。初めに出てきた順 */
export function byActor(grants: Grant[]): [string, Grant[]][] {
  const all = new Map<string, Grant[]>();
  for (const one of grants) all.set(one.to, [...(all.get(one.to) ?? []), one]);
  return [...all];
}

/** 名前を尋ねる参照。重なりと、WMHの参照でないものは除き、一度に尋ねられる数に分ける */
export function asked(refs: (string | null | undefined)[], most = 200): string[][] {
  const all = [...new Set(refs.filter((one): one is string => !!one && !!KIND_NAMES[kindOf(one)]))];
  return Array.from({ length: Math.ceil(all.length / most) }, (_, at) => all.slice(at * most, (at + 1) * most));
}

export interface Name { ref: string; status: string; title: string | null; state: string | null }
export interface Names { state: "read" | "unavailable" | "unlinked"; why: string | null; items: Name[] | null }

/** 題。読めない、ない、題がないを、分けて書く */
export function titleOf(ref: string, names: Map<string, Name> | null): string {
  const kind = KIND_NAMES[kindOf(ref)] ?? "記録";
  const found = names?.get(ref);
  if (!found) return `${kind}（名前を取得できない）`;
  if (found.status === "not_found" || found.status === "lost") return `${kind}（今はない）`;
  return found.title ?? `${kind}（題がない）`;
}

/** 尋ねた参照（`key`）と、その返事。取得できなければ `names` は `null` */
export interface Answered { key: string; names: Map<string, Name> | null }

/** 今の題。今の参照の返事を待つ間は、前の返事にないものを「読んでいる」とする。待ち終える前に、取得できないと書かない */
export function nameNow(ref: string, read: Answered | null, key: string): string {
  if (!read?.names?.has(ref) && read?.key !== key) return `${KIND_NAMES[kindOf(ref)] ?? "記録"}（読んでいる）`;
  return titleOf(ref, read.names);
}

const REVIEW: Record<string, string> = {
  dependency_cancelled: "先に終える作業が中止された", dependency_corrected: "先に終えた作業の受入が訂正された",
  integration_plan_changed: "取り込み先が変わった", question_withdrawn: "問いが取り下げられた", child_reopened: "子の作業がやり直しになった",
  report_not_accepted: "根拠の報告が、受け入れられた状態でなくなった", evidence_lost: "根拠が失われた",
};
export const reviewWords = (code: string) => REVIEW[code] ?? `この画面が知らない理由（${code}）`;
