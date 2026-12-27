import assert from "node:assert/strict";
import { test } from "node:test";

import { type Found, type Product, kbpCanStart, needsRejoin, productState, productsDone } from "./products.ts";

const one = (name: Product["name"], part: Partial<Product> = {}): Product =>
  ({ name, linked: false, usable: false, program: null, state: "fits", version: "0.1.0", why: null, data: "ready", ...part });
const found = (wmh: Partial<Product>, kbp: Partial<Product>, part: Partial<Found> = {}): Found =>
  ({ products: [one("wmh", wmh), one("kbp", kbp)], user_actor: null, automation_actor: null, kbp_user: null, ...part });

test("使える実行ファイルがなければ、データの様子は見ない", () => {
  assert.equal(productState(one("wmh", { state: "unknown", data: "missing" })), "absent");
  assert.equal(productState(one("wmh", { state: "other" })), "absent");
  assert.equal(productState(one("wmh", { data: "unknown" })), "unclear");
  assert.equal(productState(one("wmh", { data: "missing" })), "missing");
});

test("KBPのデータは、WMHにデータがあれば、つないだ人を管理者にして作る", () => {
  assert.equal(kbpCanStart(found({ data: "missing" }, {})), "name");
  assert.equal(kbpCanStart(found({ state: "unknown" }, {})), "name");
  assert.equal(kbpCanStart(found({}, {})), "wmh_first");
  assert.equal(kbpCanStart(found({}, {}, { user_actor: "wmh:actor/A" })), "actor");
});

test("KBPだけで使っていた名前が残る間は、つなぎ直しを出す", () => {
  const linked = { linked: true };
  const both = { user_actor: "wmh:actor/A", kbp_user: "架空の人" };
  assert.equal(needsRejoin(found(linked, linked, both)), true);
  assert.equal(needsRejoin(found(linked, {}, both)), false);
  assert.equal(needsRejoin(found(linked, linked, { user_actor: "wmh:actor/A" })), false);
  assert.equal(needsRejoin(found({}, linked, { kbp_user: "架空の人" })), false);
  assert.equal(productsDone(found(linked, linked, both)), false);
});

test("使えるものを全部つないだら、次へ進める。何もつないでいなければ、もう一度聞く", () => {
  const linked = { linked: true };
  assert.equal(productsDone(found(linked, { state: "unknown" })), true);
  assert.equal(productsDone(found(linked, {})), false);
  assert.equal(productsDone(found({ state: "unknown" }, { state: "unknown" })), false);
});
