import assert from "node:assert/strict";
import { test } from "node:test";

import { speakerOf } from "./speaker.ts";

for (const [speaker, expected] of [
  [undefined, { tag: "あなた", kind: "user", rewindable: true }],
  ["", { tag: "あなた", kind: "user", rewindable: true }],
  ["user", { tag: "あなた", kind: "user", rewindable: true }],
  ["auto_resume", { tag: "自動再開", kind: "auto", badge: "ACZ" }],
  ["child:調査:結果", { tag: "調査:結果", kind: "child", badge: "子スレッド" }],
  ["child:", { tag: "子スレッド", kind: "child", badge: "子スレッド" }],
  ["peer:相談", { tag: "相談", kind: "peer", badge: "ピア" }],
  ["peer:", { tag: "（題なし）", kind: "peer", badge: "ピア" }],
  ["coordinator", { tag: "統括のスレッド", kind: "coordinator", badge: "統括" }],
  ["codex", { tag: "不明な話者", kind: "unknown", badge: "codex" }],
  ["something", { tag: "不明な話者", kind: "unknown", badge: "something" }],
  [42, { tag: "不明な話者", kind: "unknown" }],
] as const) {
  test(`話者 ${JSON.stringify(speaker)} の札・種類・巻き戻し可否`, () => {
    assert.deepEqual(speakerOf(speaker), expected);
  });
}
