import assert from "node:assert/strict";
import { test } from "node:test";

import { HOME, type Nav, fromHash, navOfState, sameNav, toHash } from "./nav.ts";

const thread: Nav = { view: "thread", thread: "t-1", mobile: "main" };

test("場所は URL に書けて、同じ場所に読み戻せる", () => {
  const places: Nav[] = [
    thread,
    { view: "notifications", thread: null, mobile: "main" },
    { view: "approvals", thread: null, mobile: "main" },
  ];
  for (const place of places) {
    const back = fromHash(toHash(place));
    assert.ok(back && sameNav(back, place), toHash(place));
  }
  assert.equal(toHash(thread), "#/thread/t-1");
  assert.equal(toHash(HOME), "#/");
});

test("選んでいたスレッドは、ほかの画面の URL には持ち越さない", () => {
  assert.equal(toHash({ ...thread, view: "notifications" }), "#/notifications");
  assert.equal(toHash({ ...thread, view: "approvals" }), "#/approvals");
});

test("読めない URL は、場所として扱わない", () => {
  for (const hash of ["", "#", "#/", "#/unknown", "#/thread", "#/thread/a/b", "#/templates", "#/thread/%E0%A4%A"]) {
    assert.equal(fromHash(hash), null, hash);
  }
});

test("幅の狭い画面の列が違えば、別の場所として扱う", () => {
  assert.ok(!sameNav(thread, { ...thread, mobile: "sessions" }));
  assert.ok(sameNav(thread, { ...thread }));
});

test("履歴の値は、形が合うものだけを読む", () => {
  assert.deepEqual(navOfState({ nav: thread, index: 3 }), { nav: thread, index: 3 });
  assert.equal(navOfState(null), null);
  assert.equal(navOfState({ nav: thread }), null);
  assert.equal(navOfState({ index: 1 }), null);
  assert.equal(navOfState("x"), null);
  assert.equal(navOfState({ nav: { ...thread, view: "board" }, index: 1 }), null, "今は無い画面");
});
