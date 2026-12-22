// 画面のいまの場所と、URL の `#` より後ろとの対応。画面の部品から切り離して、試験できるようにしてある。

/** 中央に出す画面。 */
export type View = "thread" | "notifications" | "approvals";

/** 幅の狭い画面で、出している列。 */
export type MobilePane = "sessions" | "main" | "side";

/** 画面のいまの場所。 */
export interface Nav {
  view: View;
  /** 選んでいるスレッド。 */
  thread: string | null;
  mobile: MobilePane;
}

export const HOME: Nav = { view: "thread", thread: null, mobile: "sessions" };

const PAGES: View[] = ["notifications", "approvals"];

/** いまの場所を、URL の `#` より後ろの形にする。 */
export function toHash(nav: Nav): string {
  if (nav.view === "thread") {
    return nav.thread === null ? "#/" : `#/thread/${encodeURIComponent(nav.thread)}`;
  }
  return `#/${nav.view}`;
}

const decode = (part: string): string | null => {
  try {
    return decodeURIComponent(part);
  } catch {
    return null;
  }
};

/**
 * URL の `#` より後ろから、場所を読む。読めない形は `null`。
 * 場所を指している URL は、幅の狭い画面でも、その中身の列を出す。
 */
export function fromHash(hash: string): Nav | null {
  const parts = hash.replace(/^#\/?/, "").split("/");
  if (parts.length === 1 && parts[0] === "") return null;
  const [head, first, second] = parts;
  if (head === "thread" && first && second === undefined) {
    const thread = decode(first);
    return thread ? { view: "thread", thread, mobile: "main" } : null;
  }
  if (first === undefined && PAGES.includes(head as View)) {
    return { view: head as View, thread: null, mobile: "main" };
  }
  return null;
}

export const sameNav = (a: Nav, b: Nav): boolean =>
  a.view === b.view &&
  a.thread === b.thread &&
  a.mobile === b.mobile;

/** 履歴に載せた値から、場所を読む。形が合わなければ `null`。 */
export function navOfState(state: unknown): { nav: Nav; index: number } | null {
  if (typeof state !== "object" || state === null) return null;
  const { nav, index } = state as { nav?: Partial<Nav>; index?: unknown };
  if (!nav || typeof index !== "number") return null;
  // 画面を更新する前の履歴に、今は無い画面が残っていることがある。
  if (nav.view !== "thread" && !PAGES.includes(nav.view as View)) return null;
  return {
    nav: {
      view: nav.view as View,
      thread: typeof nav.thread === "string" ? nav.thread : null,
      mobile: nav.mobile ?? "main",
    },
    index,
  };
}
