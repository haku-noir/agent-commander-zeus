// 秘密を消す画面の形と言葉、押せる条件（docs/DETAIL.md 11章「秘密を消す」「3製品から消す」）。
// 画面の部品から離してあり、単独で試験する。消す文字列は、ここでは受け取らない。
import { isAccepted, type Need } from "./erasing.ts";
import { visible } from "./permit.ts";
import { time } from "./words.ts";

export type Product = "wmh" | "kbp" | "acz";
export const PRODUCTS: Record<Product, string> = { wmh: "WMH", kbp: "KBP", acz: "ACZ" };

export interface Spot { ref: string | null; field: string; count: number }
/** `earlier` は、前に示したが、今の返事にないもの。なくなったとは言えない */
export interface Beyond { kind: string; place: string; at: string | null; together: boolean; earlier?: boolean }
export interface Warning { code: string; message: string; ref?: string }

/** 製品が答えたこと */
export interface Told { found: Spot[]; count: number; pending: boolean; remaining: string[]; outside: Beyond[]; warnings: Warning[] }

/** `closed` は、残っているかもしれないと知って、利用者が閉じた印 */
export interface Result extends Partial<Told> { why?: string; again?: number; unchecked?: boolean; unsure?: boolean; closed?: boolean }
export interface ErasingSide { product: Product; state: string; shown: number | null; result: Result | null; updated_at: string }

/** 消去の様子。`now` は、今消している製品 */
export interface Erasure { op: string; reason: string; at: string; products: ErasingSide[]; now: Product | null; now_seconds?: number | null }

/** 今の製品を始めてからの時間。WMHとKBPは、返事を60分まで待つ。途中でやめる口はない */
export function longWords(product: Product, seconds: number): string {
  const spent = seconds < 60 ? `${seconds}秒` : `${Math.floor(seconds / 60)}分`;
  return `始めてから${spent}${product === "acz" ? "" : "。返事は最長60分待つ"}`;
}

/** 見たもの。`read` でなければ、件数はない */
export interface Side extends Partial<Told> { product: Product; state: "read" | "unavailable" | "unlinked"; why?: string; before?: ErasingSide; /** 続けても、サーバーが呼ばない */ unsure?: boolean }

export interface Guard { table: string; row: string; effect: "removed" | "changed" | { widened: { to: string } }; loosens: boolean }

/** 文章ではない添付 */
export interface Extra { id: string; found: boolean; name: string | null; thread: string | null }

export interface Looked {
  /** そのまま、消す口に渡す */
  seen: string;
  products: Side[];
  whole: boolean;
  needs_count: boolean;
  needs: string[];
  guards: Guard[];
  attachments: Extra[];
}

export function sideHead(side: Side): string {
  if (side.state === "unlinked") return "つないでいないので、調べていない";
  if (side.state !== "read") return `取得できない（${visible(side.why ?? "わけは分からない")}）。あるかは分からない`;
  if (!side.count) return side.pending ? "見つかっていないが、終わりまで調べられていない" : "見つからない";
  return `${side.count}件${side.pending ? "。終わりまで調べられていない" : ""}`;
}

/** 全体について言えること。件数は足さない。調べ切れていなければ、「ほかにない」と言わない */
export function verdict(look: Looked): string[] {
  const none = look.products.every((one) => !one.count);
  const scope = look.products.some((one) => one.state === "unlinked") ? "つないでいる製品" : "3製品";
  const mistyped = "打ち間違いかもしれないので、文字列を確かめてください。";
  if (!look.whole) {
    return [...(none ? [`見つかりませんでした。${mistyped}`] : []), "終わりまで調べられていない製品があるので、ほかにもあるかもしれません。"];
  }
  return [none ? `${scope}の中には、ありません。${mistyped}` : `${scope}の中には、ここに出ているほかにはありません。`];
}

/** 続きでは、済んだ製品は消さない */
const left = (product: Product, before?: ErasingSide[]) => !before?.some((one) => one.product === product && one.state === "done");

const UNREACHABLE = "accept_unreachable";
const ACCEPT: Record<string, string> = {
  [UNREACHABLE]: "使えない控えと、壊れて移したDBには残ることを承知して消す",
  wmh_unread: "WMHは調べられないので、WMHには残ることを承知して、ほかを消す",
  kbp_unread: "KBPは調べられないので、KBPには残ることを承知して、ほかを消す",
};

export interface Accept extends Need { text: string }

/** 消すために承知の要るもの。`refused` は、消そうとして断られたときに、足りないと言われたもの */
export function needs(look: Looked, refused: string[], before?: ErasingSide[]): Accept[] {
  const words = new Set([...look.needs, ...refused]);
  for (const one of look.products) {
    if (one.state === "unavailable" && one.product !== "acz" && left(one.product, before)) words.add(`${one.product}_unread`);
  }
  if (!left("acz", before)) words.delete(UNREACHABLE);
  return Object.keys(ACCEPT).filter((word) => words.has(word)).map((word) => {
    const why = look.products.find((one) => `${one.product}_unread` === word)?.why ?? null;
    const unreachable = look.products.flatMap((one) => one.outside ?? []).filter((one) => one.kind === "unusable_backup" || one.kind === "broken");
    const of = word === UNREACHABLE ? unreachable.map((one) => one.place).join(" ") : (why ?? "");
    return { word, text: ACCEPT[word], why, of };
  });
}

/** 短い文字列で、件数を入れてもらう製品 */
export const counted = (look: Looked, before?: ErasingSide[]) =>
  look.needs_count ? look.products.filter((one) => !!one.count && left(one.product, before)) : [];

/** 新しい消去で、どこにも見つからず、選んだ添付もない */
export const nothing = (look: Looked, before: ErasingSide[] | undefined, picked: string[]) =>
  !before && look.whole && look.products.every((one) => !one.count) && !look.attachments.some((one) => one.found) && !picked.length;

export interface Typed {
  /** 承知の印。言葉ごとの、印を付けた中身 */
  ticked: Record<string, string | undefined>;
  counts: Partial<Record<Product, string>>;
  reason: string;
  refused?: string[];
  /** 消すと選んだ添付 */
  picked?: string[];
}

/** 続きで、初めはあった（か見られなかった）のに見つからず、続けても呼ばない製品。消えたのか、文字列が違うのかは分からない。
 *  件数では決めず、サーバーの印を見る。返事の届かなかった製品は、0件でも、呼べば確かめられる */
export const missed = (side: Side) => side.unsure === true;

/** 前の続きで、見つからないまま操作IDを使った。どの文字列でも、この消去ではもう消せない */
const usedUp = (side: ErasingSide) => side.state === "unknown" && !!side.result?.unsure;

export function missedWords({ product, before }: Side): string {
  if (before && usedUp(before)) return `${PRODUCTS[product]}では、この消去は、もう使えない。残っているかもしれないなら、新しく「秘密を消す」から始める。`;
  const shown = before?.shown ?? null;
  const first = shown === null ? "は、初めは見られず、" : `では、初めは${shown}件あったが、`;
  return `${PRODUCTS[product]}${first}この文字列では見つからない。違う文字列かもしれない。`;
}

/** 続きで、消すか確かめられる製品があるか */
export const sendable = (look: Looked, before: ErasingSide[]) =>
  look.products.some((one) => one.state === "read" && left(one.product, before) && !missed(one));

export function ready(look: Looked, before: ErasingSide[] | undefined, typed: Typed): boolean {
  return !nothing(look, before, typed.picked ?? [])
    && (!before || sendable(look, before))
    && needs(look, typed.refused ?? [], before).every((one) => isAccepted(one, typed.ticked))
    && counted(look, before).every((one) => (typed.counts[one.product] ?? "").normalize("NFKC").trim() === String(one.count))
    && (!!before || !!typed.reason.trim());
}

/** 終わって、疑いもない */
export const clean = ({ state, result }: ErasingSide) =>
  state === "done" && !result?.unsure && !result?.unchecked && result?.again === undefined;

/** 続きで消すのは、済んでいない製品だけ。済んだと言えないまま残るものは、新しい消去で確かめる */
export function resumeNote(side: ErasingSide): string {
  if (side.state !== "done") return "";
  return clean(side) ? "済んでいるので、消さない" : "この続きでは消さない。確かめて消すには、新しく「秘密を消す」から始める";
}

/** 設定の画面に並べる消去。済んでも閉じてもいない製品がある */
export const listed = ({ products }: Erasure) => products.some((one) => !clean(one) && !one.result?.closed);

/** 済んでいないまま、閉じた消去 */
export const isClosed = (erasure: Erasure) => !listed(erasure) && !erasure.products.every(clean);

export function stateWords(side: ErasingSide, now: Product | null): string {
  const { state, result } = side;
  if (now === side.product && state !== "done") return "消しています";
  if (state === "done") {
    if (result?.unsure) return "消えたか、文字列が違うか、分かりません";
    if (result?.again !== undefined) return `消した後に、また書かれています（${result.again}件）。済んでいません`;
    if (result?.unchecked) return "消しましたが、また書かれていないかは、確かめられませんでした";
    return "消しました";
  }
  if (state === "pending") return "終わっていません。残っている所があります";
  if (state === "changed") return `見た後に変わったので、消していません${result?.count === undefined ? "" : `（今は${result.count}件）`}`;
  if (state === "refused") return "断られました";
  if (state === "unknown") return usedUp(side) ? "消えたか分かりません。この消去では、もう消せません" : "消えたか分かりません";
  if (state === "waiting") return result?.unsure ? "消えたか、文字列が違うか、分からないので、まだ消していません" : "まだ消していません";
  return visible(state);
}

const OPEN = /^acz:thread\/([^#]+)(?:#turn=(\d+))?$/;

/** 見つけた所。会話は、名前と番号で示す。`named` は、会話の番号から名前 */
export function placeWords(ref: string | null, named: (id: string) => string): string {
  if (ref === null) return "参照のない所";
  const talk = OPEN.exec(ref);
  return talk ? `${named(talk[1])}${talk[2] ? `の${talk[2]}番` : ""}` : visible(ref);
}

const FIELDS: Record<string, string> = {
  title: "題", input: "入力", utterance: "発言", tool_call: "道具の呼び出し", tool_result: "道具の結果", file_name: "ファイル名",
  note: "現在地", message: "依頼と返信", handover: "引き継ぎ文", attachment: "添付", approval: "許可の記録", outside: "ほかの製品へ送った内容",
  notice: "知らせ", instructions: "指示と役割", setting: "設定", reason: "理由", body: "本文",
};
/** ほかの製品の言葉は、知らないものもある */
export const fieldWords = (field: string) => FIELDS[field] ?? visible(field);

const KINDS: Record<string, string> = {
  provider_history: "プロバイダの側に残った会話", workspace_file: "作業フォルダのファイル", export: "前に書き出したもの",
  unusable_backup: "使えないので調べられない控え", broken: "壊れて移したDB", backup_copy: "ほかの場所の控え",
  source: "この文章が書かれた会話", original: "写した元",
};

/** 消去が届かない所。ほかの製品の中で一緒に消えるものと、残るものを分ける */
export function leftWords(all: Beyond[], named: (id: string) => string) {
  const word = (one: Beyond) =>
    `${KINDS[one.kind] ?? visible(one.kind)}：${placeWords(one.place, named)}${one.at ? `（${time(one.at)}）` : ""}`;
  // いくつかの製品が、同じ所を挙げる
  const words = (together: boolean) => {
    // 同じ所が、今も示されていれば、「前に示した」とは添えない
    const earlier = new Map<string, boolean>();
    for (const one of all.filter((each) => each.together === together)) {
      const said = word(one);
      earlier.set(said, (earlier.get(said) ?? true) && !!one.earlier);
    }
    return [...earlier].map(([said, old]) => (old ? `${said}（前に示した。今は確かめられていない）` : said));
  };
  return { together: words(true), stays: words(false) };
}

/** どの消去でも、消えずに残り得るもの */
export const ALWAYS_LEFT =
  "base64やURLの形に書き換えたもの、エージェントの一時ファイル、ほかの場所へ写した控えと書き出し";

const GUARDS: Record<string, string> = {
  scan_words: "検査で探す語", tool_classes: "道具の分類", path_rules: "送らない場所", profile_versions: "役割の権限", settings: "設定",
};

/** 消すと変わる守り */
export function guardWords({ table, effect, loosens }: Guard): string {
  const name = GUARDS[table] ?? visible(table);
  const what = typeof effect === "object" ? `${name}を、上のフォルダ ${visible(effect.widened.to)} へ広げる`
    : effect === "removed" ? `${name}がなくなる` : `${name}の中の文字列が置き換わる`;
  return `${what}${loosens ? "（守りが緩む）" : ""}`;
}
