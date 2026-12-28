// 会話を消す前に見るものの形と言葉（docs/DETAIL.md 11章「会話を消すとき」）。画面の部品から離してあり、単独で試験する。
// WMHとKBPに書いたものの言葉は、巻き戻しの窓でも使う。
import { LETTERS, type Leaving } from "./ops.ts";
import { visible } from "./permit.ts";

export interface Item { ref: string; title?: string | null; excerpt_bytes?: number }

/** WMHかKBPに書いたもの。`read` でなければ、`items` は `null`。空ではない */
export interface Wrote { product: string; state: string; why: string | null; count: number | null; items: Item[] | null }

export interface UsedPlace { name: string; kind: string; path: string }

export interface EraseShown {
  /** そのまま、消す口に渡す */
  seen: object;
  answering: boolean;
  letters: Leaving["letters"];
  inputs: number;
  unrecorded: number;
  background?: string;
  sent: { message: string; kind: string; other: string }[];
  heirs: { thread: string; title: string | null; kind: string }[];
  /** 会話が使った作業場所。ファイルは残る */
  places: UsedPlace[];
  wrote: Wrote[];
  unsettled: { op: string; product: string; command: string }[];
  backups: { id: string; at: string | null }[];
}

const MOST_NAMES = 30;

function names(items: Item[]): string {
  const all = [...new Map(items.map((one) => [one.ref, visible(one.title ? `「${one.title}」` : one.ref)])).values()];
  const more = all.length - MOST_NAMES;
  return `${all.slice(0, MOST_NAMES).join("、")}${more > 0 ? `、ほか${more}件` : ""}`;
}

/** 取得できないものは、「ない」にしない。`none` なら、ないことと、調べていないことも出す */
export function writtenWords(all: Wrote[], none = false): string[] {
  return all.flatMap((one) => {
    const product = one.product.toUpperCase();
    if (one.state === "unlinked") return none ? [`${product}は、つないでいないので調べていない`] : [];
    if (one.state !== "read" || !one.items) return [`${product}に書いたものは取得できない（${visible(one.why ?? "わけは分からない")}）。あるかは分からない`];
    if (!one.items.length) return none ? [`${product}に書いたものはない`] : [];
    const count = new Set(one.items.map((item) => item.ref)).size;
    const copied = one.items.filter((item) => (item.excerpt_bytes ?? 0) > 0);
    return [`${product}に書いたもの ${count}件：${names(one.items)}`, ...(copied.length ? [`写した抜粋が${product}に残る：${names(copied)}`] : [])];
  });
}

/** 消すために承知の要るもの。消す口の `accept` に書く言葉と、わけ。`of` は、承知の印を付ける中身 */
export interface Need { word: string; why: string | null; of: string }

/** 印は、見せた中身に付ける。中身が替われば、外れる。`ticked` は、言葉ごとの、印を付けた中身 */
export const isAccepted = (need: Need, ticked: Record<string, string | undefined>) => ticked[need.word] === need.of;

export const ACCEPT: Record<string, string> = {
  wmh_unread: "WMHを調べないまま消す（この会話を元にした記録が残っていても、分からない）",
  kbp_unread: "KBPを調べないまま消す（記録や、写した抜粋が残っていても、分からない）",
  unsettled: "結果の分からない操作を、分からないまま終わりにする（もう送らない）",
};

/** 断りの `needs` と `detail` から、言葉ごとのわけ */
export function refusedNeeds(needs: string[], detail: unknown): Record<string, string | null> {
  const unread = (detail as { unread?: { product: string; why: string | null }[] } | undefined)?.unread ?? [];
  return Object.fromEntries(needs.map((word) => [word, unread.find((one) => `${one.product}_unread` === word)?.why ?? null]));
}

/** 見たものと、断られたもの（`refused`）から、承知の要るもの */
export function needed(shown: Pick<EraseShown, "wrote" | "unsettled">, refused: Record<string, string | null> = {}): Need[] {
  const found = new Map(Object.entries(refused));
  for (const one of shown.wrote) {
    if (one.state === "unavailable") found.set(`${one.product}_unread`, one.why);
  }
  if (shown.unsettled.length) {
    found.set("unsettled", shown.unsettled.map((one) => `${one.product.toUpperCase()}の ${one.command}`).join("、"));
  }
  // 同じ名前の別の操作に入れ替わっても、分かるように、番号も比べる
  const ops = shown.unsettled.map((one) => one.op).join(" ");
  return Object.keys(ACCEPT).filter((word) => found.has(word)).map((word) => {
    const why = found.get(word)!;
    return { word, why, of: word === "unsettled" ? `${ops} ${why}` : `${why}` };
  });
}

/** 相手の会話に残る依頼と返信。会話ごとに、種類の数。`named` は、会話の番号から名前 */
export function sentWords(sent: EraseShown["sent"], named: (id: string) => string): string[] {
  const all = new Map<string, Map<string, number>>();
  for (const one of sent) {
    const kinds = all.get(one.other) ?? new Map<string, number>();
    const kind = one.kind === "reply" ? "返信" : (LETTERS[one.kind] ?? "送ったもの");
    all.set(one.other, kinds.set(kind, (kinds.get(kind) ?? 0) + 1));
  }
  return [...all].map(([other, kinds]) =>
    `${named(other.replace("acz:thread/", ""))}に送った${[...kinds].map(([kind, count]) => `${kind} ${count}件`).join("、")}`);
}

/** 消しても残る、作業場所のファイル */
export const placeLeft = (place: UsedPlace) =>
  `作業場所「${visible(place.name)}」${place.kind === "worktree" ? "（worktree）" : ""}のファイル：${visible(place.path)}`;

export const PLACES_STAY = "作業場所のファイルは、会話を消しても変わらない。秘密を含むファイルが残り得る。「作業場所」の画面で差分を確かめて片付けられるが、片付けは一覧から外すだけで、フォルダもファイルも消えない。要らないものは、自分で消す。";
