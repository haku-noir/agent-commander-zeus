import assert from "node:assert/strict";
import { test } from "node:test";

import {
  FIVE_HOUR_MINS,
  WEEKLY_MINS,
  type WindowLike,
  breakdownWindows,
  clampPercent,
  percentText,
  quotaLevel,
  remainingText,
  ringDash,
  worstWindow,
} from "./quota.ts";

const window = (label: string, mins: number | null, used: number | null): WindowLike => ({
  label,
  window_mins: mins,
  used_percent: used,
  resets_at_ms: null,
});

test("使用率は 70% と 85% を境に色が変わる", () => {
  assert.equal(quotaLevel(0), "ok");
  assert.equal(quotaLevel(69.9), "ok");
  assert.equal(quotaLevel(70), "warn");
  assert.equal(quotaLevel(84.9), "warn");
  assert.equal(quotaLevel(85), "bad");
  assert.equal(quotaLevel(100), "bad");
});

test("分からない使用率は、0% として扱わない", () => {
  assert.equal(quotaLevel(null), "unknown");
  assert.equal(quotaLevel(undefined), "unknown");
  assert.equal(quotaLevel(Number.NaN), "unknown");
  assert.equal(clampPercent(null), null);
  assert.equal(percentText(null), "未取得");
  assert.equal(ringDash(null, 13), null);
  assert.equal(percentText(0), "0%");
});

test("使用率は 0〜100 に収めて出す", () => {
  assert.equal(clampPercent(140), 100);
  assert.equal(clampPercent(-3), 0);
  assert.equal(percentText(67.6), "68%");
});

test("同じ長さの枠からは、いちばん使っているものを選ぶ", () => {
  const windows = [
    window("A / 5h", FIVE_HOUR_MINS, 20),
    window("B / 5h", FIVE_HOUR_MINS, 91),
    window("A / weekly", WEEKLY_MINS, null),
    window("monthly", 43_200, 99),
  ];
  assert.equal(worstWindow(windows, FIVE_HOUR_MINS)?.label, "B / 5h");
  // 割合の分からない枠しか無ければ、分からないまま返す。
  assert.equal(worstWindow(windows, WEEKLY_MINS)?.used_percent, null);
  assert.equal(worstWindow(windows, 60), null);
});

test("残り時間は、1 日より短ければ時間と分、長ければ日と時間で出す", () => {
  const now = 1_000_000_000_000;
  const minutes = (count: number) => now + count * 60_000;
  assert.equal(remainingText(minutes(102), now), "1h 42m");
  assert.equal(remainingText(minutes(36), now), "0h 36m");
  assert.equal(remainingText(minutes(3 * 1440 + 8 * 60 + 5), now), "3d 08h");
  assert.equal(remainingText(minutes(1440), now), "1d 00h");
  assert.equal(remainingText(now, now), null);
  assert.equal(remainingText(minutes(-5), now), null);
  assert.equal(remainingText(null, now), null);
});

test("リングは、使用率の分だけを塗る", () => {
  const around = 2 * Math.PI * 10;
  assert.equal(ringDash(50, 10), `${(around / 2).toFixed(2)} ${(around / 2).toFixed(2)}`);
  assert.equal(ringDash(0, 10), `0.00 ${around.toFixed(2)}`);
  assert.equal(ringDash(250, 10), `${around.toFixed(2)} 0.00`);
});

test("内訳には、主な枠として出していない枠だけを出す", () => {
  const single = [window("5h", FIVE_HOUR_MINS, 10), window("weekly", WEEKLY_MINS, 20)];
  assert.deepEqual(breakdownWindows(single), []);

  const grouped = [
    window("Gemini / 5h", FIVE_HOUR_MINS, 10),
    window("Others / 5h", FIVE_HOUR_MINS, 30),
    window("weekly", WEEKLY_MINS, 20),
    window("monthly", 43_200, 5),
  ];
  assert.deepEqual(
    breakdownWindows(grouped).map((entry) => entry.label),
    ["Gemini / 5h", "Others / 5h", "monthly"],
  );
});
