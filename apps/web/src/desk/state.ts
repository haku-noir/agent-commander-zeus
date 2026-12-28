// 会話の様子を、言葉と組分けにする。画面の部品から離してあるので、ここだけで試験できる。

import { byLast } from "./merge.ts";
import type { Approval, Hold, Lost, Server, Talk } from "./types.ts";

/** `you` はあなたの番、`stop` は止まっている。色はこの二つにだけ付ける。 */
export type Tone = "you" | "stop" | "run" | "none";

export interface Status {
  tone: Tone;
  /** 何もなければ空。 */
  words: string;
  /** 利用者がすることがある。 */
  yours: boolean;
  /** まだ読んでいない返事がある。 */
  unread: boolean;
}

/** このブラウザで、どこまで読んだか。 */
export interface Seen {
  /** このブラウザで初めて開いた時刻。これより前の返事は、読んだものとする。 */
  since: string;
  /** 会話ごとの、読んだときの `answered_at`。 */
  talks: Record<string, string>;
}

export function unread(talk: Talk, seen: Seen): boolean {
  if (!talk.answered_at) return false;
  return Date.parse(talk.answered_at) > Date.parse(seen.talks[talk.id] ?? seen.since);
}

/** 読んだことにする。変わらなければ、同じものを返す。 */
export function read(talk: Talk, seen: Seen): Seen {
  if (!unread(talk, seen)) return seen;
  return { since: seen.since, talks: { ...seen.talks, [talk.id]: talk.answered_at! } };
}

export function loadSeen(stored: string | null, now: string): Seen {
  try {
    const found = JSON.parse(stored ?? "") as Partial<Seen>;
    if (typeof found.since === "string" && typeof found.talks === "object" && found.talks) return found as Seen;
  } catch {
    // 読めなければ、今から数え直す
  }
  return { since: now, talks: {} };
}

/** 利用者が決めるまで、先へ進まない理由。 */
const YOURS = ["recovery", "confirm_send", "cannot_start", "round_trip", "too_large"];

const HOLD_WORDS: Record<string, string> = {
  stopped: "停止した", recovery: "起動後の確認待ち", usage_limit: "利用上限", confirm_send: "送ってよいかの確認待ち",
  materials: "必要な材料を取得できない", too_large: "上限に収まらない", cannot_start: "起動できない", round_trip: "往復の上限",
  frozen: "作業場所が凍結された", actor_pending: "担当の登録待ち",
};
export const holdName = (reason: string) => HOLD_WORDS[reason] ?? "止まっている";

const refused = (talk: Talk, hold: Hold) => hold.reason === "actor_pending" && talk.registering?.state === "refused";

/** `clock` は、時刻を画面の形にする。 */
function holdShort(talk: Talk, hold: Hold, clock: (at: string) => string): string {
  if (refused(talk, hold)) return "担当の登録を断られた";
  if (hold.reason !== "usage_limit") return holdName(hold.reason);
  return hold.until ? `利用上限 ${clock(hold.until)}まで` : "利用上限（戻る時刻が分からない）";
}

/** `waiting` は、答えを待っている許可と問い。ほかの会話のものが混ざってよい。 */
export function status(talk: Talk, waiting: Approval[], seen: Seen, clock: (at: string) => string): Status {
  const made = (tone: Tone, words: string): Status => ({ tone, words, yours: tone === "you", unread: unread(talk, seen) });
  const mine = waiting.filter((one) => one.thread === talk.id && one.state === "waiting");
  // 一覧を読み直す前でも、会話の行の数で分かる
  if (mine.length || talk.approvals) return made("you", asked(mine, talk.approvals));
  if (talk.unknown) return made("you", "届いたか分からない");
  const yours = talk.holds.find((hold) => YOURS.includes(hold.reason) || refused(talk, hold));
  if (yours) return made("you", holdShort(talk, yours, clock));
  const now = talk.link?.now;
  const queued = talk.waiting ? `　待ち${talk.waiting}` : "";
  if (now === "stopping") return made("run", "止めている途中");
  if (talk.sent !== null || now === "answering") return made("run", `応答中${queued}`);
  if (talk.holds.length) return made("stop", holdShort(talk, talk.holds[0], clock));
  if (talk.link?.kept === "working") return made("none", "裏の処理が動いている");
  if (talk.waiting) return made("none", `待ち${talk.waiting}`);
  return made("none", unread(talk, seen) ? "新しい返事" : "");
}

function asked(mine: Approval[], count: number): string {
  const questions = mine.filter((one) => one.kind === "ask").length;
  const pushes = mine.filter((one) => one.kind === "push").length;
  if (questions && questions === mine.length) return `問いが${questions}件`;
  if (pushes && pushes === mine.length) return "pushの確認を待っている";
  if (mine.length && !questions && !pushes) return "実行の許可を待っている";
  return `答え待ち${Math.max(mine.length, count)}件`;
}

/** 起動後の確認待ちで、今も止まっている会話を、止めたわけごとに言う。なければ `null`。しまった会話は数えない */
export function heldBack(talks: Talk[]): string | null {
  const whys = talks.filter((talk) => !talk.archived_at).flatMap((talk) => talk.holds.filter((hold) => hold.reason === "recovery").slice(0, 1).map((hold) => hold.why));
  const say = (restored: boolean, words: string) => {
    const count = whys.filter((why) => (why === "restored") === restored).length;
    return count ? `${words}ので、${count}件の会話を、確かめるまで止めています。` : "";
  };
  return say(true, "控えから戻した") + say(false, "続けて落ちた") || null;
}

/**
 * 控えから戻して失われた番号の印を、出ている応答の間に置く。`before` は、その応答の番号。`null` は末尾。
 * 前をまだ読んでいなければ、読んだ所より前の分は出さない。
 */
export function lostMarks(lost: Lost[], shown: number[], older: boolean): { before: number | null; words: string }[] {
  const read = older ? lost.filter((one) => one.last >= (shown[0] ?? Infinity)) : lost;
  return read.map(({ first, last }) => ({
    before: shown.find((number) => number >= first) ?? null,
    words: `${first === last ? `${first}番` : `${first}〜${last}番`}は、控えから戻して失われた。`,
  }));
}

export interface Group { heading: string | null; talks: Talk[] }

/** 「あなたの番」を上にまとめる。片付けた会話は出さない。`narrow` は、題で絞る文字。組の中は、最後に入力した順。 */
export function arrange(talks: Talk[], narrow: string, yours: (talk: Talk) => boolean): Group[] {
  const word = narrow.trim().toLocaleLowerCase();
  const shown = byLast(talks.filter((talk) => !talk.archived_at && (!word || (talk.title ?? "").toLocaleLowerCase().includes(word))));
  const top = shown.filter(yours);
  const rest = shown.filter((talk) => !yours(talk));
  return [
    { heading: "あなたの番", talks: top },
    { heading: top.length ? "ほかの会話" : null, talks: rest },
  ].filter((group) => group.talks.length);
}

/** 止めている理由の帯で押せるもの。 */
export type Action =
  | { do: "release"; label: string; reason: string; peer: string | null }
  /** `same` は、今のプロバイダのままで、送る範囲を選び直す。 */
  | { do: "switch"; label: string; to: "same" | "other" }
  | { do: "workspaces"; label: string }
  | { do: "actor"; label: string };

export interface Banner { tone: "you" | "stop"; title: string; detail: string; actions: Action[] }

/** 送れないか、送ってよいか確かめられないのが、ある番から後の内容。 */
const FROM_TURN = /Turn (\d+) から後/;

/** 止めている理由の一つと、次にできること。`told` は、止めたときの知らせの本文（サーバーが書いたまま）。 */
export function banner(talk: Talk, hold: Hold, clock: (at: string) => string, told?: unknown): Banner {
  const release = (label: string): Action => ({ do: "release", label, reason: hold.reason, peer: hold.peer });
  const made = (detail: string, ...actions: Action[]): Banner => ({
    tone: YOURS.includes(hold.reason) || refused(talk, hold) ? "you" : "stop",
    title: refused(talk, hold) ? "担当の登録を断られた" : holdName(hold.reason),
    detail,
    actions,
  });
  switch (hold.reason) {
    case "stopped":
      return made("入力を送っても、再開する。", release("再開する"));
    case "usage_limit": {
      const next = hold.until ? `${clock(hold.until)}に解けたら、続きを送る。` : "戻る時刻が分からないので、自動では続けない。";
      return made(next, { do: "switch", label: "プロバイダを替える", to: "other" }, release("今すぐ試す"));
    }
    case "recovery": {
      const why = hold.why === "restored" ? "控えから戻したので、止めた。" : hold.why === "crashed" ? "続けて落ちたので、止めた。" : "";
      return made(`${why}何が届いたかを確かめてから、続ける。`, release("確かめた。続ける"));
    }
    case "confirm_send": {
      const range: Action = { do: "switch", label: "送る範囲を選び直す", to: "same" };
      const other: Action = { do: "switch", label: "ほかのプロバイダに替える", to: "other" };
      const { why, known } = (told ?? {}) as { why?: unknown; known?: unknown };
      // 送れないと分かったのか、確かめられないのかを、分けて言う
      const sure = known === true;
      const from = FROM_TURN.exec(typeof why === "string" ? why : "")?.[1];
      // 知らせが取れないこともあるので、番号が分からなくても、どれも押せる
      const what = sure ? "送れない" : "送ってよいか確かめられない";
      if (!from) return made(`${what}ものがある。`, range, other, release("確かめ直す"));
      const title = sure ? "今のプロバイダに送れなくなった" : "今のプロバイダに送ってよいか確かめられない";
      return { ...made(`${from}番から後に、今のプロバイダに${what}内容がある。`, range, other), title };
    }
    case "cannot_start":
      return made("CLIが入っていて、ログインしているかを確かめる。", release("もう一度始める"));
    case "round_trip":
      return made("会話の間のやり取りが、上限に達した。", release("続ける"));
    case "too_large":
      return made("現在地か指示を縮めるか、モデルかプロバイダを替えると、もう一度試す。", { do: "switch", label: "プロバイダを替える", to: "other" });
    case "materials":
      return made("間を空けて、自動で試し直している。");
    case "frozen":
      return made("作業場所の凍結を解くと、続く。", { do: "workspaces", label: "作業場所を見る" });
    case "actor_pending": {
      const choose: Action = { do: "actor", label: "担当を選び直す" };
      const without = release("担当なしで始める");
      if (refused(talk, hold)) return made(talk.registering?.message ?? "わけは分からない。", choose, without);
      const trouble = talk.registering?.trouble;
      const why = trouble ? `まだ登録できていない（${trouble}）。送り直している。` : "";
      return made(`${why}登録できるまで、最初の応答を始めない。`, choose, without);
    }
    default:
      return made("");
  }
}

/** 停止で止めるものがある。止めている理由があれば、自動の再開などを止める意味があるので、ある。 */
export const stoppable = (talk: Talk, turns: { state: string; preparing: boolean }[]) =>
  talk.sent !== null || talk.link?.now === "answering" || talk.link?.now === "stopping" || talk.waiting > 0 || talk.holds.length > 0 ||
  turns.some((one) => one.state === "sent" || one.preparing);

/** 前に読んだものを、捨てなければならないか。控えから戻したか、何かを消した */
export const isStale = (before: Pick<Server, "generation" | "erased">, now: Pick<Server, "generation" | "erased">) =>
  before.generation !== now.generation || before.erased.words !== now.erased.words || before.erased.places !== now.erased.places;
