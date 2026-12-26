import assert from "node:assert/strict";
import { test } from "node:test";

import { answered, byLast, joined, merged, unsaved } from "./merge.ts";

test("読み足したものは、重ねずに番号の順に並ぶ", () => {
  const row = (id: number, text: string) => ({ id, text });
  assert.deepEqual(merged([row(9, "前"), row(10, "前")], [row(10, "後"), row(2, "後")], (one) => one.id), [row(2, "後"), row(9, "前"), row(10, "後")]);
  const talk = (id: string, last_at: string | null) => ({ id, last_at, created_at: "2" });
  assert.deepEqual(byLast([talk("a", "1"), talk("b", null), talk("c", "3")]).map((one) => one.id), ["c", "b", "a"]);
  const turn = (number: number, order: number | null, line: number | null = null) => ({ number, order, line });
  const shown = (turns: ReturnType<typeof turn>[]) => answered(turns).map((one) => one.number);
  assert.deepEqual(shown([turn(1, 1), turn(2, null, 1), turn(3, 2), turn(4, null, 2)]), [1, 3, 2, 4]);
  // 待ちは、サーバーの決めた送る順。取り下げて終わったものは、番号の順で、その前に置く
  assert.deepEqual(shown([turn(1, 1), turn(2, null, 2), turn(3, null), turn(4, null, 1)]), [1, 3, 4, 2]);
});

test("保存の切れ目で分かれた文章は、つながって出る", () => {
  const event = (seq: number, kind: string, text: string) => ({ seq, id: "", turn: 1, kind, text, data: null, result: null });
  const events = [event(1, "agent", "太"), event(2, "agent", "字"), event(3, "tool_call", "x"), event(4, "agent", "終")];
  const shown = (writing: string) => joined(events, writing).map((one) => one.text);
  assert.deepEqual([shown(""), shown("わり")], [["太字", "x", "終"], ["太字", "x", "終わり"]]);
  assert.deepEqual(joined([], "初め").map((one) => one.text), ["初め"]);
});

test("保存した文章は、書いている途中の文章から除く", () => {
  assert.equal(unsaved("", "こん"), "こん");
  assert.equal(unsaved("こんに", "こんにちは"), "ちは");
  assert.equal(unsaved("前から開いていたこんに", "んにちは"), "ちは");
  assert.equal(unsaved("こんにちは", "ちは"), "");
  assert.equal(unsaved("別", "ちは"), "ちは");
});

test("中身の変わらない行は、前の物のまま返す", () => {
  const row = (id: number, text: string) => ({ id, text });
  const before = [row(1, "一"), row(2, "二")];
  const key = (one: { id: number }) => one.id;
  assert.equal(merged(before, [row(2, "二")], key), before);
  const after = merged(before, [row(2, "直した"), row(1, "一")], key);
  assert.deepEqual([after === before, after[0] === before[0], after[1].text], [false, true, "直した"]);
  assert.equal(merged(before, [row(3, "三")], key).length, 3);
});
