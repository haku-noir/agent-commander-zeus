// 会話の並びの決まり。取り消した範囲、ツールの記録のまとめ方、画面を送る位置を決める。

/** 記録のうち、並びを決めるのに使う部分。 */
export interface SeqEvent {
  seq: number;
  kind: string;
  payload_json: Record<string, unknown>;
}

/** 会話を巻き戻した記録の種類。 */
export const REWOUND = "conversation_rewound";

/**
 * 巻き戻しで取り消した範囲。それぞれ、両端を含まない（`after < seq < before`）。
 * 記録そのものは消えないので、画面の側で出さないようにする。
 */
export function discardedRanges(events: SeqEvent[]): [number, number][] {
  const ranges: [number, number][] = [];
  for (const event of events) {
    const to = event.payload_json.to_seq;
    if (event.kind === REWOUND && typeof to === "number") ranges.push([to, event.seq]);
  }
  return ranges;
}

/** 取り消した範囲に入らない記録だけを残す。 */
export function retained<T extends SeqEvent>(events: T[]): T[] {
  const ranges = discardedRanges(events);
  if (ranges.length === 0) return events;
  return events.filter(
    (event) => !ranges.some(([after, before]) => event.seq > after && event.seq < before),
  );
}

export type Grouped<T> = { type: "single"; item: T } | { type: "tools"; items: T[] };

/**
 * 続けて並んだツールの記録（実行と結果）を、1 つにまとめる。
 * 1 件だけのものは、まとめずにそのまま出す。
 */
export function groupTools<T>(items: T[], isTool: (item: T) => boolean): Grouped<T>[] {
  const out: Grouped<T>[] = [];
  let run: T[] = [];
  const flush = () => {
    if (run.length === 1) out.push({ type: "single", item: run[0] });
    else if (run.length > 1) out.push({ type: "tools", items: run });
    run = [];
  };
  for (const item of items) {
    if (isTool(item)) {
      run.push(item);
      continue;
    }
    flush();
    out.push({ type: "single", item });
  }
  flush();
  return out;
}

/**
 * 会話を自動で送る位置。
 *
 * ふつうは一番下まで送る。ただし、読み始める発言（`anchorTop`）の先頭が画面の上端より上へ
 * 出てしまうときは、その先頭で止める。長い返事が届いても、先頭から読める。
 */
export function scrollTarget(view: {
  scrollHeight: number;
  clientHeight: number;
  /** 読み始める発言の先頭の位置。無ければ `null`。 */
  anchorTop: number | null;
}): number {
  const bottom = Math.max(0, view.scrollHeight - view.clientHeight);
  if (view.anchorTop === null) return bottom;
  return Math.min(bottom, Math.max(0, view.anchorTop));
}

/** 画面のキーボードが出ているとみなす、高さの減り方（px）。 */
export const KEYBOARD_MIN_SHRINK = 140;

/**
 * 画面のキーボードが出ているか。キーボードが出ると、見えている高さが大きく減る。
 * アドレスバーの出入りくらいの小さな変化では、出ているとみなさない。
 */
export const keyboardOpen = (fullHeight: number, visibleHeight: number) =>
  fullHeight - visibleHeight > KEYBOARD_MIN_SHRINK;
