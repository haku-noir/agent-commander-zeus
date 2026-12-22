import assert from "node:assert/strict";
import { test } from "node:test";
import type { Thread } from "./api.ts";
import { coalesce, paneState } from "./threadLoading.ts";

const archived = { thread_id: "t", status: "archived" } as Thread;
const found = { id: "t", thread: archived };
const failed = { id: "t", thread: null };

test("復元直後と先読み中は一覧の到着順によらず読み込み中", () => {
  assert.ok(paneState("t", null, null, false, false).loading);
  assert.ok(paneState("t", null, null, true, true).loading);
  assert.ok(paneState("t", null, failed, false, true).loading);
  assert.ok(paneState("t", null, failed, true, false).loading);
});

test("先読みしたアーカイブを即表示し、一覧が届いたらそちらを優先する", () => {
  assert.deepEqual(paneState("t", null, found, false, false), { thread: archived, loading: false });
  const listed = { ...archived, title: "一覧" };
  assert.equal(paneState("t", listed, found, true, true).thread, listed);
  assert.equal(paneState("t", listed, null, true, false).thread, listed);
});

test("選択を変えたら前の先読み結果を使わない", () => {
  assert.deepEqual(paneState("other", null, found, true, true), { thread: null, loading: true });
});

test("未選択か、先読み失敗かつ両一覧にないときだけ案内を出す", () => {
  const welcome = { thread: null, loading: false };
  assert.deepEqual(paneState(null, null, null, false, false), welcome);
  assert.deepEqual(paneState("t", null, failed, true, true), welcome);
});

test("取得中の再接続や更新は初回を中断せず、完了後の一回にまとめる", async () => {
  const gate = Promise.withResolvers<void>();
  const signals: AbortSignal[] = [];
  const { refresh } = coalesce(async (signal) => {
    signals.push(signal);
    await gate.promise;
  });
  const done = refresh();
  void refresh();
  void refresh();
  assert.equal(signals.length, 1);
  assert.equal(signals[0].aborted, false);
  gate.resolve();
  await done;
  assert.equal(signals.length, 2);
  await refresh();
  assert.equal(signals.length, 3);
});

test("アンマウント時には進行中の取得と予約を取り消す", async () => {
  const signals: AbortSignal[] = [];
  const { refresh, cancel } = coalesce(async (signal) => { signals.push(signal); });
  const done = refresh();
  void refresh();
  cancel();
  await done;
  assert.equal(signals.length, 1);
  assert.equal(signals[0].aborted, true);
});
