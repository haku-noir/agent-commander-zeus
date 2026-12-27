import assert from "node:assert/strict";
import { test } from "node:test";

import type { Decision } from "./inbox.ts";
import { cannotResend, missingFor, openable, sentLines } from "./missing.ts";

const one = (part: Partial<Decision>): Decision => ({ op: "1", product: "wmh", what: "task.return", ref: "wmh:task/A", state: "missing", code: "lost", message: null, trouble: null, at: "", ...part });

test("消えた判断は、製品ごとに", () => {
  const all = [one({}), one({ op: "2", state: "done" }), one({ op: "3", product: "kbp" })];
  assert.deepEqual(missingFor(all, "wmh").map((each) => each.op), ["1"]);
});

test("送り直せるのは、下したときと同じ版だけ", () => {
  assert.equal(cannotResend(3, { rev: 3 }), null);
  assert.match(cannotResend(3, { rev: 4 })!, /版が変わっている/);
  assert.match(cannotResend(3, null)!, /見つからない/);
  // 更新番号を渡さない判断（代理の記録の確認）
  assert.equal(cannotResend(null, { rev: 9 }), null);
  assert.equal(openable("wmh:task/0123456789ABCDEFGHJKMNPQRS"), true);
  assert.equal(openable("kbp:proposal/0123456789ABCDEFGHJKMNPQRS@2"), true);
  assert.equal(openable("wmh:task"), false);
});

test("送り直す前に、送る中身を言葉で出す", () => {
  assert.deepEqual(sentLines({ choice: 2, scope: "今回", for_old_target: true }), ["選んだ番号：2", "当てはまる範囲：今回", "前の版についての答えとして確定する"]);
  assert.deepEqual(sentLines({ kind: "counter", text: "どれ？" }), ["種類：質問返し", "文：どれ？"]);
  assert.deepEqual(sentLines({ items: [{ record: "R", action: "cancel", reason: "まだ" }] }), ["わけ：まだ"]);
  assert.deepEqual(sentLines({ new_field: { a: 1 } }), ['new_field：{"a":1}']);
  assert.deepEqual(sentLines(null), []);
});
