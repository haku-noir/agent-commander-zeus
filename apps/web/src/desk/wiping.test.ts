// 秘密を消す画面の言葉と、押せる条件。文字列と参照は、どれも架空のもの。
import assert from "node:assert/strict";
import { test } from "node:test";

import {
  type ErasingSide, type Looked, type Side, ALWAYS_LEFT, clean, isClosed, listed, guardWords, leftWords, missed, missedWords, needs, placeWords, ready, resumeNote, sideHead, stateWords, verdict,
} from "./wiping.ts";

const read = (product: Side["product"], count: number, more: Partial<Side> = {}): Side => ({
  product, state: "read", count, pending: false, remaining: [], outside: [], warnings: [],
  found: count ? [{ ref: `${product}:entry/1`, field: "body", count }] : [], ...more,
});
const looked = (products: Side[], more: Partial<Looked> = {}): Looked => ({
  seen: "01", products, whole: true, needs_count: false, needs: [], guards: [], attachments: [], ...more,
});
const side = (state: string, result: ErasingSide["result"] = null, product: ErasingSide["product"] = "wmh"): ErasingSide => ({
  product, state, shown: 3, result, updated_at: "2030-04-01T00:00:00.000Z",
});
const typed = { ticked: {}, counts: {}, reason: "会話に貼った" };

test("acz_46 件数は製品ごとに出し、足さない。取得できない製品は、わけを出す", () => {
  assert.equal(sideHead(read("wmh", 3)), "3件");
  assert.equal(sideHead(read("kbp", 0)), "見つからない");
  assert.equal(sideHead(read("kbp", 0, { pending: true })), "見つかっていないが、終わりまで調べられていない");
  assert.equal(sideHead({ product: "wmh", state: "unavailable", why: "使われて\u200bいる" }), "取得できない（使われて⟨U+200B⟩いる）。あるかは分からない");
  assert.equal(sideHead({ product: "kbp", state: "unlinked" }), "つないでいないので、調べていない");
  assert.ok(!verdict(looked([read("wmh", 3), read("acz", 1)])).join("").includes("4件"));
});

test("acz_46 調べ切れていなければ「ほかにない」と書かない。0件は、打ち間違いかもしれないと一緒に出す", () => {
  const unread: Side = { product: "wmh", state: "unavailable", why: "止まっている" };
  const part = verdict(looked([unread, read("acz", 0)], { whole: false })).join("");
  assert.ok(part.includes("見つかりませんでした") && part.includes("打ち間違い"), part);
  assert.ok(part.includes("ほかにもあるかもしれません") && !part.includes("ほかにはありません") && !part.includes("中にはありません"), part);
  const none = verdict(looked([read("wmh", 0), read("kbp", 0), read("acz", 0)])).join("");
  assert.ok(none.includes("3製品の中には、ありません") && none.includes("打ち間違い"), none);
  const some = verdict(looked([{ product: "wmh", state: "unlinked" }, read("acz", 2)])).join("");
  assert.equal(some, "つないでいる製品の中には、ここに出ているほかにはありません。");
});

test("acz_46 短い文字列は、製品ごとの件数を入れるまで押せない", () => {
  const short = looked([read("wmh", 3), read("kbp", 0), read("acz", 1)], { needs_count: true });
  assert.ok(!ready(short, undefined, typed));
  assert.ok(!ready(short, undefined, { ...typed, counts: { wmh: "3" } }));
  assert.ok(!ready(short, undefined, { ...typed, counts: { wmh: "4", acz: "1" } }));
  assert.ok(ready(short, undefined, { ...typed, counts: { wmh: " ３ ", acz: "1" } }));
});

test("acz_46 承知の要るものは一つずつで、印は見せた中身に付ける。わけがなければ押せない", () => {
  const before = looked(
    [{ product: "wmh", state: "unavailable", why: "止まっている" }, read("acz", 1, { outside: [{ kind: "unusable_backup", place: "控え1", at: null, together: false }] })],
    { whole: false, needs: ["accept_unreachable"] },
  );
  const all = needs(before, []);
  assert.deepEqual(all.map((one) => one.word), ["accept_unreachable", "wmh_unread"]);
  const ticked = Object.fromEntries(all.map((one) => [one.word, one.of]));
  assert.ok(ready(before, undefined, { ...typed, ticked }));
  assert.ok(!ready(before, undefined, { ...typed, ticked: { wmh_unread: ticked.wmh_unread } }));
  assert.ok(!ready(before, undefined, { ...typed, ticked, reason: "  " }));
  // わけが替われば、印は外れる
  const later = { ...before, products: [{ product: "wmh", state: "unavailable", why: "読めない" } as Side, before.products[1]] };
  assert.ok(!ready(later, undefined, { ...typed, ticked }));
  // 断りで足されたものも、承知が要る
  assert.deepEqual(needs(looked([read("acz", 1)]), ["kbp_unread"]).map((one) => one.word), ["kbp_unread"]);
});

test("acz_46 消すものがなければ押せない。続きは、片付けの残る製品なら、何も見つからなくても押せる", () => {
  const none = looked([read("wmh", 0), read("acz", 0)]);
  assert.ok(!ready(none, undefined, typed));
  const left = looked([read("wmh", 0, { before: side("pending") }), read("acz", 0)]);
  assert.ok(ready(left, [side("pending")], typed));
  const image = { ...none, attachments: [{ id: "1", found: false, name: "plan.png", thread: null }] };
  assert.ok(!ready(image, undefined, typed));
  assert.ok(ready(image, undefined, { ...typed, picked: ["1"] }));
  // 続きでは、済んだ製品の承知は要らない
  const unread = looked([{ product: "wmh", state: "unavailable", why: "止まっている" }, read("acz", 1)], { whole: false });
  assert.deepEqual(needs(unread, [], [side("done")]), []);
});

test("acz_46 続きで、初めはあった製品が0件なら、そう出して、送る相手に数えない", () => {
  const was = (state: string, shown: number | null = 3, product: ErasingSide["product"] = "wmh"): ErasingSide => ({ ...side(state, null, product), shown });
  const resumed = (...sides: [ErasingSide, number][]) => {
    const all = sides.map(([before, count]) => read(before.product, count, { before }));
    return { look: looked(all), before: sides.map(([before]) => before) };
  };
  const pressable = ({ look, before }: ReturnType<typeof resumed>) => ready(look, before, typed);
  for (const state of ["waiting", "changed", "refused", "unknown"]) {
    for (const shown of [3, null]) {
      const only = resumed([was(state, shown), 0], [was("done", 1, "acz"), 0]);
      assert.ok(missed(only.look.products[0]!, []), `${state} ${shown}`);
      assert.ok(!pressable(only), `${state} ${shown}`);
    }
  }
  assert.equal(missedWords(resumed([was("waiting"), 0]).look.products[0]!), "WMHでは、初めは3件あったが、この文字列では見つからない。違う文字列かもしれない。");
  assert.equal(missedWords(resumed([was("unknown", null, "kbp"), 0]).look.products[0]!), "KBPは、初めは見られず、この文字列では見つからない。違う文字列かもしれない。");
  // 見つかった製品か、片付けの残る製品か、初めから0件の製品があれば、続けられる
  assert.ok(pressable(resumed([was("waiting"), 0], [was("waiting", 1, "acz"), 1])));
  assert.ok(pressable(resumed([was("waiting"), 2])));
  const rest = resumed([was("pending", 3, "kbp"), 0], [was("done", 1, "acz"), 0]);
  assert.ok(!missed(rest.look.products[0]!, []) && pressable(rest));
  const empty = resumed([was("waiting"), 0], [was("waiting", 0, "kbp"), 0]);
  assert.ok(!missed(empty.look.products[1]!, []) && pressable(empty));
  // 添付は件数に入らない。文字列の入った添付があれば、ACZは見つかっていて、消すと選べる
  const held = resumed([was("waiting", 2, "acz"), 0]);
  const image = { id: "1", found: true, name: "plan.png", thread: null };
  assert.ok(!missed(held.look.products[0]!, [image]));
  assert.ok(ready({ ...held.look, attachments: [image] }, held.before, typed));
  assert.ok(missed(held.look.products[0]!, [{ ...image, found: false }]));
  assert.ok(!pressable(held));
  // 済んだ製品しか読めなければ、押せない
  assert.ok(!pressable(resumed([was("done", 1, "acz"), 2])));
  assert.equal(stateWords(side("waiting", { unsure: true }), null), "消えたか、文字列が違うか、分からないので、まだ消していません");
});

test("acz_46 終わり方は製品ごとに分け、また書かれた・確かめられない・分からないは、済んだにしない", () => {
  const of = (one: ErasingSide, now: ErasingSide["product"] | null = null) => stateWords(one, now);
  assert.equal(of(side("done", {})), "消しました");
  assert.ok(clean(side("done", {})));
  for (const [result, words] of [
    [{ again: 2 }, "消した後に、また書かれています（2件）。済んでいません"],
    [{ unchecked: true }, "また書かれていないかは、確かめられませんでした"],
    [{ unsure: true }, "消えたか、文字列が違うか、分かりません"],
  ] as const) {
    assert.ok(of(side("done", result)).includes(words), words);
    assert.ok(!clean(side("done", result)));
  }
  assert.equal(of(side("pending", {})), "終わっていません。残っている所があります");
  assert.equal(of(side("changed", { count: 5 })), "見た後に変わったので、消していません（今は5件）");
  assert.equal(of(side("refused", { why: "許されない" })), "断られました");
  assert.equal(of(side("unknown")), "消えたか分かりません");
  assert.equal(of(side("waiting")), "まだ消していません");
  assert.equal(of(side("waiting"), "wmh"), "消しています");
  assert.ok(!["pending", "changed", "refused", "unknown", "waiting"].some((state) => clean(side(state))));
});

test("acz_46 消えないものは、一緒に消えるものと分ける。見えない文字は印にする", () => {
  const found = looked([
    read("kbp", 1, { outside: [{ kind: "original", place: "wmh:doc/1", at: null, together: true }, { kind: "backup_copy", place: "置き\u202e場所", at: null, together: false }] }),
    read("acz", 1, { outside: [{ kind: "provider_history", place: "claude", at: null, together: false }, { kind: "<new>", place: "x", at: null, together: false }] }),
  ]);
  const { together, stays } = leftWords(found.products.flatMap((one) => one.outside ?? []), () => "");
  assert.deepEqual(together, ["写した元：wmh:doc/1"]);
  assert.deepEqual(stays, ["ほかの場所の控え：置き⟨U+202E⟩場所", "プロバイダの側に残った会話：claude", "<new>：x"]);
});

test("acz_46 場所は会話の名前と番号で示す。守りは、緩むことを分けて書く", () => {
  const named = (id: string) => `「${id === "01T" ? "計画" : "取得できない会話"}」`;
  assert.equal(placeWords("acz:thread/01T#turn=2", named), "「計画」の2番");
  assert.equal(placeWords("acz:thread/01T", named), "「計画」");
  assert.equal(placeWords("wmh:doc/01D@1", named), "wmh:doc/01D@1");
  assert.equal(placeWords(null, named), "参照のない所");
  assert.equal(guardWords({ table: "path_rules", row: "x", effect: { widened: { to: "C:/a" } }, loosens: false }), "送らない場所を、上のフォルダ C:/a へ広げる");
  assert.equal(guardWords({ table: "scan_words", row: "x", effect: "removed", loosens: true }), "検査で探す語がなくなる（守りが緩む）");
  assert.equal(guardWords({ table: "settings", row: "x", effect: "changed", loosens: false }), "設定の中の文字列が置き換わる");
});

test("acz_46 続きで消さない製品は、済んでいなければ、新しい消去が要ると書く。同じ所は、一度だけ出す", () => {
  assert.equal(resumeNote(side("pending", {})), "");
  assert.equal(resumeNote(side("done", {})), "済んでいるので、消さない");
  for (const result of [{ again: 2 }, { unchecked: true }, { unsure: true }]) {
    assert.equal(resumeNote(side("done", result)), "この続きでは消さない。確かめて消すには、新しく「秘密を消す」から始める");
  }
  const one = { kind: "original", place: "wmh:doc/1", at: null, together: true };
  assert.deepEqual(leftWords([one, one], () => "").together, ["写した元：wmh:doc/1"]);
});

test("acz_46 ほかの製品の控えの話は、3製品から消す画面には出さない。前に示した所は、今は確かめられていないと添える", () => {
  assert.ok(!ALWAYS_LEFT.includes("控えの中"), ALWAYS_LEFT);
  const place = { kind: "original", place: "wmh:doc/1", at: null, together: false };
  const old = { ...place, place: "wmh:doc/2", earlier: true };
  // 同じ所が、今も示されていれば、添えない
  const { stays } = leftWords([{ ...place, earlier: true }, place, old], () => "");
  assert.deepEqual(stays, ["写した元：wmh:doc/1", "写した元：wmh:doc/2（前に示した。今は確かめられていない）"]);
});

test("acz_46 閉じた消去は、並びから外す。済んだことにはしない", () => {
  const erasure = (...products: ErasingSide[]) => ({ op: "01", reason: "鍵", at: "2030-04-01T00:00:00.000Z", now: null, products });
  const open = erasure(side("done", {}), side("pending", {}, "kbp"));
  const closed = erasure(side("done", {}), side("pending", { closed: true }, "kbp"));
  assert.deepEqual([listed(open), listed(closed), isClosed(open), isClosed(closed)], [true, false, false, true]);
  assert.ok(!clean(closed.products[1]));
  // 済んだだけの消去は、閉じたとは言わない
  assert.deepEqual([listed(erasure(side("done", {}))), isClosed(erasure(side("done", {})))], [false, false]);
});
