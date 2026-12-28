import assert from "node:assert/strict";
import { test } from "node:test";

import { amount, heavy, leftWords, spanWords, type Total, type QuotaWindow } from "./usage.ts";

const total = (output: number | null): Total => ({ responses: 1, unknown: 0, input_tokens: null, cached_tokens: null, output_tokens: output });

test("分からない応答があれば「以上」、一つも分からなければ「分からない」", () => {
  assert.equal(amount(1234, 0), "1,234");
  assert.equal(amount(1234, 2), "1,234以上");
  assert.equal(amount(0, 0), "0");
  assert.equal(amount(null, 0), "分からない");
});

test("出力の多い順で、分からないものは後", () => {
  assert.deepEqual(heavy([total(null), total(1), total(9)]).map((one) => one.output_tokens), [9, 1, null]);
});

test("分からない枠と、戻る時刻を過ぎた値を、余裕があると出さない", () => {
  const window: QuotaWindow = { label: "5h", window_mins: 300, used_percent: 40, resets_at: "2030-01-01T00:00:00.000Z", status: "ok", seen_at: null };
  const before = Date.parse("2029-12-31T23:00:00.000Z");
  assert.equal(leftWords(window, before), "40%使った。上限まで余裕がある");
  assert.equal(leftWords({ ...window, used_percent: null, status: "unknown" }, before), "使った割合は分からない。状態は分からない");
  assert.equal(leftWords(window, Date.parse(window.resets_at!)), "戻る時刻を過ぎた。今の値は、まだ知らされていない");
  assert.deepEqual([300, 10080, 90, null].map(spanWords), ["5時間", "7日", "90分", "長さは分からない"]);
});
