import assert from "node:assert/strict";
import { test } from "node:test";
import type { Thread } from "./api.ts";
import { policyBody, policyDisplay, policyKey, resumeLabel, weeklyPercent } from "./rateLimit.ts";

const now = new Date(2025, 11, 31, 8).getTime();
const thread = {
  thread_id: "sample", status: "active", rate_limit_action: "auto_resume",
  auto_resume_weekly_limit_percent: 85, resume_scheduled_at: now, fallback_pending: false,
} as Thread;

test("当日は時分だけ、翌日以降は日付も付ける", () => {
  assert.equal(resumeLabel(new Date(2025, 11, 31, 9, 5).getTime(), now), "09:05 に自動再開を予約中");
  assert.equal(resumeLabel(new Date(2026, 0, 1, 0, 1).getTime(), now), "1/1 00:01 に自動再開を予約中");
});

test("時刻に達した予約は、過去の時刻を予定として案内しない", () => {
  for (const at of [0, now - 1, now]) assert.equal(resumeLabel(at, now), "まもなく再開を確認します");
});

test("予約なし、未取得、不正な時刻は予約として表示しない", () => {
  for (const at of [null, undefined, NaN, Infinity, Number.MAX_VALUE]) assert.equal(resumeLabel(at, now), null);
});

test("古いサーバーでは動作と割合を補わず、片方だけ欠けても操作できない", () => {
  assert.deepEqual(policyDisplay({}), { label: "未取得", percent: "未取得", editable: false });
  assert.equal(policyDisplay({ ...thread, rate_limit_action: undefined }).editable, false);
  assert.equal(policyDisplay({ ...thread, auto_resume_weekly_limit_percent: undefined }).editable, false);
  assert.equal(policyDisplay({ ...thread, status: "archived" }).editable, false);
  assert.deepEqual(policyDisplay({ ...thread, auto_resume_weekly_limit_percent: 0 }),
    { label: "解除後に自動再開", percent: "0", editable: true });
});

test("週間枠の上限は 0〜100 の整数だけを受け付ける", () => {
  for (const value of ["0", "85", "100"]) assert.equal(weeklyPercent(value), Number(value));
  for (const value of ["", " ", "-1", "101", "1.0", "99.9", "1e2", "0x10", "85%"]) {
    assert.equal(weeklyPercent(value), null, value);
  }
});

test("動作だけの変更と週間枠の保存で許された項目だけを送る", () => {
  for (const action of ["manual", "auto_resume", "auto_fallback"] as const) {
    assert.deepEqual(policyBody(action), { rate_limit_action: action });
  }
  assert.deepEqual(policyBody("auto_resume", 0),
    { rate_limit_action: "auto_resume", auto_resume_weekly_limit_percent: 0 });
  for (const n of [-1, 12.5, 101, NaN]) assert.throws(() => policyBody("auto_resume", n));
  assert.throws(() => policyBody("manual", 85));
});

test("一覧の再取得では編集中の値を保ち、設定や予約が変われば破棄する", () => {
  assert.equal(policyKey(thread), policyKey({ ...thread, activity: "running" }));
  for (const change of [
    { rate_limit_action: "manual" }, { auto_resume_weekly_limit_percent: 80 },
    { resume_scheduled_at: null }, { resume_scheduled_at: now + 1 }, { fallback_pending: true },
    { status: "archived" }, { thread_id: "other" },
  ] as Partial<Thread>[]) assert.notEqual(policyKey(thread), policyKey({ ...thread, ...change }));
});
