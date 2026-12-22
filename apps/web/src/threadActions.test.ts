import assert from "node:assert/strict";
import { test } from "node:test";
import type { Project, Thread } from "./api.ts";
import { changesArchives, clearsSelection, threadConfirmation, workspaceConfirmation } from "./threadActions.ts";

const parent = { thread_id: "p", project_id: "a", title: "<題>&", activity: "idle", status: "idle" } as Thread;
const child = { ...parent, thread_id: "c", parent_thread_id: "p", status: "active" } as Thread;
const archived = { ...child, status: "archived" } as Thread;
const project = { project_id: "a", name: "<例>" } as Project;

test("削除は題を文字のまま示し、過去ログの子も確認に含める", () => {
  const message = "スレッド『<題>&』を削除しますか？画面から完全に消え、元に戻せません。";
  assert.equal(threadConfirmation("delete", parent, [parent]), message);
  assert.equal(threadConfirmation("delete", parent, [parent, archived]),
    message + "\n子スレッドは親から外れて残ります。");
});

test("アーカイブの注意は稼働と子の有無で変わる", () => {
  const plain = threadConfirmation("archive", parent, [parent]);
  assert.doesNotMatch(plain, /稼働中|子スレッド/);
  const warning = threadConfirmation("archive", { ...parent, activity: "running" }, [parent, child]);
  assert.match(warning, /稼働中/);
  assert.match(warning, /子スレッド/);
  assert.match(threadConfirmation("archive", { ...parent, activity: "waiting_approval" }, []), /稼働中/);
});

test("ワークスペースの件数は子と待機中を含み、他の場所と過去ログを除く", () => {
  const threads = [parent, child, { ...archived, thread_id: "old" }, { ...parent, project_id: "b" }];
  assert.equal(workspaceConfirmation(project, threads),
    "ワークスペース『<例>』を一覧から削除しますか？含まれるアクティブなスレッド 2 件はすべて過去ログ（アーカイブ）へ移ります。PC 上のフォルダは削除されません。");
  assert.match(workspaceConfirmation(project, [archived]), / 0 件/);
});

test("削除時点の選択と一致するときだけ解除する", () => {
  assert.ok(clearsSelection("p", "p"));
  assert.ok(!clearsSelection("c", "p"));
  assert.ok(!clearsSelection(null, "p"));
});

test("過去ログの再取得は移動・復元・削除の通知で行う", () => {
  assert.ok(changesArchives("thread.archived"));
  assert.ok(changesArchives("thread.deleted"));
  assert.ok(changesArchives("project.deleted"));
  assert.ok(!changesArchives("thread.status"));
  assert.ok(!changesArchives("project.updated"));
});
