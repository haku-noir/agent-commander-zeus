import { test } from "node:test";
import assert from "node:assert/strict";
import { mergeStream } from "./stream.ts";

test("復元中に先着した差分、重複、後続の差分を UTF-16 位置で合わせる", () => {
  const snapshot = { generation: 2, offset: 0, text: "文🌱字" };
  const delta = { generation: 2, offset: 3, text: "字列" };
  for (const merged of [mergeStream(snapshot, delta), mergeStream(delta, snapshot)]) {
    assert.equal(merged.text, "文🌱字列");
    assert.deepEqual(mergeStream(merged, delta), merged);
    assert.equal(mergeStream(merged, { ...delta, offset: 5, text: "。" }).text, "文🌱字列。");
  }
});

test("確定後に古い取得結果や差分が戻っても本文が復活しない", () => {
  const old = { generation: 1, offset: 0, text: "途中" };
  const clear = { generation: 2, offset: 0, text: "" };
  assert.deepEqual(mergeStream(old, clear), clear);
  assert.deepEqual(mergeStream(clear, old), clear);
  const next = { ...clear, text: "次" };
  assert.deepEqual(mergeStream(next, clear), next);
  assert.deepEqual(mergeStream(next, old), next);
});
