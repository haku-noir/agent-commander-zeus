import assert from "node:assert/strict";
import { test } from "node:test";

import { amount, heavy, type Total } from "./usage.ts";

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
