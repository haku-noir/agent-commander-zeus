import assert from "node:assert/strict";
import { test } from "node:test";

import { choose, isPicture, MOST_BYTES, sizeWords } from "./attach.ts";

const file = (name: string, size: number) => ({ name, size });

test("上げる前に、空、大きすぎる、多すぎるものを除く", () => {
  const { take, refused } = choose([file("a", 1), file("empty", 0), file("big", MOST_BYTES + 1), file("edge", MOST_BYTES)], 0);
  assert.deepEqual(take.map((one) => one.name), ["a", "edge"]);
  assert.deepEqual(refused.map((one) => one.name), ["empty", "big"]);
  const many = choose(Array.from({ length: 5 }, (_, n) => file(`${n}`, 1)), 6);
  assert.equal(many.take.length, 2);
  assert.equal(many.refused.length, 3);
});

test("大きさは、読める単位にする。絵にするのは、4つの形だけ", () => {
  assert.equal(sizeWords(5), "5バイト");
  assert.equal(sizeWords(1025), "2 KB");
  assert.equal(sizeWords(MOST_BYTES), "20.0 MB");
  assert.equal(isPicture("image/png"), true);
  assert.equal(isPicture("image/svg+xml"), false);
});
