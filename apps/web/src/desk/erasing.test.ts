import assert from "node:assert/strict";
import { test } from "node:test";

import { type Wrote, isAccepted, needed, placeLeft, refusedNeeds, sentWords, writtenWords } from "./erasing.ts";

const item = (ref: string, title: string | null, excerpt_bytes?: number) => ({ ref, title, excerpt_bytes });
const read = (product: string, ...items: ReturnType<typeof item>[]): Wrote =>
  ({ product, state: "read", why: null, count: new Set(items.map((one) => one.ref)).size, items });
const unread = (product: string): Wrote => ({ product, state: "unavailable", why: "架空のわけ", count: null, items: null });

test("ACZ-9：書いた記録は、数と名前で出し、写した抜粋は分けて出す。同じ対象は一度だけ", () => {
  const all = [
    read("wmh", item("wmh:task/1", "並べ替え"), item("wmh:task/1", "並べ替え"), item("wmh:question/2", null)),
    read("kbp", item("kbp:knowledge/3", "撮影日の読み方", 33), item("kbp:knowledge/4", "手引き", 0)),
  ];
  assert.deepEqual(writtenWords(all), [
    "WMHに書いたもの 2件：「並べ替え」、wmh:question/2",
    "KBPに書いたもの 2件：「撮影日の読み方」、「手引き」",
    "写した抜粋がKBPに残る：「撮影日の読み方」",
  ]);
});

test("ACZ-9：取得できないものと、つないでいないものを、「ない」にしない", () => {
  const off: Wrote = { product: "kbp", state: "unlinked", why: null, count: null, items: null };
  assert.deepEqual(writtenWords([unread("wmh"), off], true), [
    "WMHに書いたものは取得できない（架空のわけ）。あるかは分からない",
    "KBPは、つないでいないので調べていない",
  ]);
  // 巻き戻しの窓では、ないものと、つないでいない製品は出さない
  assert.deepEqual(writtenWords([read("wmh"), off]), []);
  assert.deepEqual(writtenWords([read("wmh")], true), ["WMHに書いたものはない"]);
});

test("名前が多ければ、数は全部、名前は30件まで", () => {
  const many = Array.from({ length: 32 }, (_, n) => item(`wmh:task/${n}`, `仕事${n}`));
  const [line] = writtenWords([read("wmh", ...many)]);
  assert.ok(line.startsWith("WMHに書いたもの 32件：「仕事0」"));
  assert.ok(line.endsWith("「仕事29」、ほか2件"), line);
});

test("ACZ-9：承知が要るのは、調べられない製品と、結果の分からない操作。断られたものも足す", () => {
  const shown = { wrote: [unread("wmh"), read("kbp")], unsettled: [] };
  const words = (needs: ReturnType<typeof needed>) => needs.map(({ word, why }) => ({ word, why }));
  assert.deepEqual(words(needed(shown)), [{ word: "wmh_unread", why: "架空のわけ" }]);
  const refused = refusedNeeds(["kbp_unread", "unsettled"], { unread: [{ product: "kbp", why: "返事がない" }] });
  assert.deepEqual(words(needed({ wrote: [read("wmh"), read("kbp")], unsettled: [] }, refused)), [
    { word: "kbp_unread", why: "返事がない" },
    { word: "unsettled", why: null },
  ]);
  const left = { wrote: [], unsettled: [{ op: "1", product: "wmh", command: "question add" }] };
  assert.deepEqual(words(needed(left)), [{ word: "unsettled", why: "WMHの question add" }]);
});

test("相手の会話に残るものは、会話ごとに、種類の数で出す", () => {
  const sent = [
    { message: "acz:message/1", kind: "request", other: "acz:thread/a" },
    { message: "acz:message/2", kind: "reply", other: "acz:thread/a" },
    { message: "acz:message/3", kind: "reply", other: "acz:thread/a" },
    { message: "acz:message/4", kind: "notice", other: "acz:thread/b" },
  ];
  assert.deepEqual(sentWords(sent, (id) => `「${id}」`), ["「a」に送った依頼 1件、返信 2件", "「b」に送った連絡 1件"]);
});

test("ACZ-9：承知の印は、見せた中身に付く。わけや、結果の分からない操作が替われば、外れる", () => {
  const one = { op: "1", product: "wmh", command: "question add" };
  const [first] = needed({ wrote: [], unsettled: [one] });
  const ticked = { [first.word]: first.of };
  assert.equal(isAccepted(first, ticked), true);
  // 同じ名前の操作に入れ替わっても、外れる
  for (const unsettled of [[{ ...one, op: "2" }], [one, { ...one, op: "2" }]]) {
    assert.equal(isAccepted(needed({ wrote: [], unsettled })[0], ticked), false);
  }
  const [kbp] = needed({ wrote: [unread("kbp")], unsettled: [] });
  assert.equal(isAccepted(kbp, { kbp_unread: kbp.of }), true);
  assert.equal(isAccepted({ ...kbp, of: "ほかのわけ" }, { kbp_unread: kbp.of }), false);
  assert.equal(isAccepted(kbp, {}), false);
});

test("ACZ-9：WMHとKBPの題とわけは、見えない文字を印にする", () => {
  const all = [read("wmh", item("wmh:task/1", "請求\u202e書")), { ...unread("kbp"), why: "返事\u200bがない" }];
  assert.deepEqual(writtenWords(all), [
    "WMHに書いたもの 1件：「請求⟨U+202E⟩書」",
    "KBPに書いたものは取得できない（返事⟨U+200B⟩がない）。あるかは分からない",
  ]);
});

test("消しても残る作業場所は、名前と場所を出し、worktreeはそう書く", () => {
  assert.equal(placeLeft({ name: "架空", kind: "worktree", path: "/tmp/w" }), "作業場所「架空」（worktree）のファイル：/tmp/w");
});
