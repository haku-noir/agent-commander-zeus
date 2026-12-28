// 「くわしく」で出す、渡したものと省いたものを、言葉にする。内部の記号は、画面に出さない。

import { visible } from "./permit.ts";
import type { Given } from "./types.ts";

const SECTIONS: Record<string, string> = {
  acz: "添えた文", task: "今の仕事", knowledge: "知識", place: "送らない場所", talk: "続き", note: "現在地", letter: "依頼と返信", ask: "問い", outside: "WMHとKBPからの知らせ",
  "rules:shared": "守ること（全体の指示）", "rules:workspace": "守ること（作業場所の指示）",
  "rules:role": "守ること（役割）", "rules:operations": "守ること（使える操作）",
};

const REASONS: Record<string, string> = {
  limit: "量の上限", unsendable: "このプロバイダに送れない", closes: "開くと、送れる先が減る",
  field: "指示欄に入れた", changed: "変わったので添えた", note_asked: "現在地の更新の依頼", unchecked: "控えから戻った後の確かめが終わっていない",
};

export const sectionName = (section: string | null) => (section && SECTIONS[section]) || "そのほか";
export const reasonName = (reason: string | null) => (reason && REASONS[reason]) || "";

const TURNS = /^acz:thread\/([0-9A-Z]{26})#turn=(\d+)(?:-(\d+))?$/;

/** 参照を、読める形にする。会話のほかの参照は、そのまま出す。`here` は、今の会話。 */
export function refName(ref: string, here: string, titleOf: (talk: string) => string): string {
  const found = TURNS.exec(ref);
  if (!found) return ref;
  const [, talk, from, to] = found;
  const range = to && to !== from ? `${from}〜${to}番` : `${from}番`;
  return talk === here ? range : `「${titleOf(talk)}」の${range}`;
}

export interface Line {
  section: string;
  /** 題か、参照か、範囲。なければ空。 */
  what: string;
  /** 中身を開ける、WMHとKBPの参照。節の指定は除く */
  open: string | null;
  why: string;
  bytes: number | null;
  count: number;
  text: string | null;
}

/** 中身を開いて見られる参照。これから作る操作の対象は、番号がない */
export const openable = (ref: string) => /^(wmh|kbp):[a-z]+\/[0-9A-Z]{26}(@\d+)?$/.test(ref);

/** 文の中の、初めのWMHかKBPの対象を、開ける形（節の指定を除く）で。なければ `null` */
export const outsideRef = (text: string | null | undefined): string | null =>
  /\b(wmh|kbp):[a-z]+\/[0-9A-Z]{26}(@\d+)?(?![0-9A-Z@])/.exec(text ?? "")?.[0] ?? null;

/** 渡したもの、省いたもの、エージェントが開いたものに分ける。 */
export function sorted(items: Given[], here: string, titleOf: (talk: string) => string) {
  const line = ({ section, ref, title, range, reason, bytes, count, text }: Given): Line => ({
    section: sectionName(section),
    open: outsideRef(ref),
    // 現在地の参照は、書いた所を指すので、版の方を出す
    what: title !== null ? visible(title) : ref && section !== "note" ? refName(ref, here, titleOf) : (range?.match(/^v(\d+)/)?.[1] ?? "").replace(/^\d+$/, "第$&版"),
    why: reasonName(reason),
    bytes,
    count,
    text,
  });
  const of = (how: Given["how"]) => items.filter((one) => one.how === how).map(line);
  return { given: of("given"), omitted: of("omitted"), opened: of("opened") };
}

/** 量。分からなければ「取得できない」と書き、0にしない。 */
export function size(bytes: number | null): string {
  if (bytes === null) return "取得できない";
  return bytes < 1024 ? `${bytes} B` : `${(bytes / 1024).toFixed(1)} KB`;
}
