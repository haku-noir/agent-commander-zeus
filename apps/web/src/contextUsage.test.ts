import assert from "node:assert/strict";
import { test } from "node:test";
import { contextDisplay } from "./contextUsage.ts";

test("直近の使用率と残りトークンを示す", () => {
  assert.deepEqual(contextDisplay({ used: 125, limit: 1000 }), {
    percent: "12.5%",
    detail: "直近の報告で 125 / 1,000 トークン使用（12.5%）、残り 875 トークン",
  });
  assert.equal(contextDisplay({ used: 0, limit: 500 })?.percent, "0%");
  assert.match(contextDisplay({ used: 501, limit: 500 })!.detail, /残り 0 トークン/);
});

test("欠測や不正な値から割合を作らない", () => {
  for (const value of [undefined, null, { used: 1, limit: 0 }, { used: -1, limit: 10 }]) {
    assert.equal(contextDisplay(value), null);
  }
});
