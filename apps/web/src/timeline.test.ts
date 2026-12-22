import assert from "node:assert/strict";
import { test } from "node:test";

import {
  type SeqEvent,
  discardedRanges,
  groupTools,
  keyboardOpen,
  retained,
  scrollTarget,
} from "./timeline.ts";

const event = (seq: number, kind: string, payload: Record<string, unknown> = {}): SeqEvent => ({
  seq,
  kind,
  payload_json: payload,
});

test("巻き戻した先より後で、巻き戻しの記録より前のものを取り消す", () => {
  const events = [
    event(1, "user_message"),
    event(2, "assistant_message"),
    event(3, "user_message"),
    event(4, "assistant_message"),
    event(5, "conversation_rewound", { to_seq: 2 }),
    event(6, "user_message"),
  ];
  assert.deepEqual(discardedRanges(events), [[2, 5]]);
  assert.deepEqual(
    retained(events).map((e) => e.seq),
    [1, 2, 5, 6],
  );
});

test("巻き戻しが無ければ、そのまま返す。重なった巻き戻しも扱う", () => {
  const plain = [event(1, "user_message"), event(2, "assistant_message")];
  assert.equal(retained(plain), plain);

  const twice = [
    event(1, "user_message"),
    event(2, "assistant_message"),
    event(3, "conversation_rewound", { to_seq: 1 }),
    event(4, "user_message"),
    event(5, "conversation_rewound", { to_seq: 0 }),
    event(6, "user_message"),
  ];
  assert.deepEqual(
    retained(twice).map((e) => e.seq),
    [5, 6],
  );
  // 先の指定が読めない記録は、何も取り消さない。
  const broken = [event(1, "user_message"), event(2, "conversation_rewound", { to_seq: "x" })];
  assert.deepEqual(discardedRanges(broken), []);
});

test("続けて並んだツールの記録を、1 つにまとめる", () => {
  const isTool = (item: string) => item.startsWith("t");
  assert.deepEqual(groupTools(["m1", "tool1", "tool2", "tool3", "m2", "tool4", "m3", "tool5", "tool6"], isTool), [
    { type: "single", item: "m1" },
    { type: "tools", items: ["tool1", "tool2", "tool3"] },
    { type: "single", item: "m2" },
    { type: "single", item: "tool4" },
    { type: "single", item: "m3" },
    { type: "tools", items: ["tool5", "tool6"] },
  ]);
  assert.deepEqual(groupTools([], isTool), []);
});

test("短い返事は一番下まで送り、長い返事は先頭で止める", () => {
  // 返事が画面に収まる。
  assert.equal(scrollTarget({ scrollHeight: 2000, clientHeight: 600, anchorTop: 1700 }), 1400);
  // 返事が画面より長い。先頭を画面の上端に合わせる。
  assert.equal(scrollTarget({ scrollHeight: 3000, clientHeight: 600, anchorTop: 1700 }), 1700);
  // 読み始める発言が無ければ、一番下。
  assert.equal(scrollTarget({ scrollHeight: 3000, clientHeight: 600, anchorTop: null }), 2400);
  // 中身が画面より短ければ、動かさない。
  assert.equal(scrollTarget({ scrollHeight: 300, clientHeight: 600, anchorTop: 100 }), 0);
});

test("高さが大きく減ったときだけ、キーボードが出ているとみなす", () => {
  assert.equal(keyboardOpen(800, 800), false);
  assert.equal(keyboardOpen(800, 744), false, "アドレスバーの出入り");
  assert.equal(keyboardOpen(800, 480), true);
});
