import assert from "node:assert/strict";
import { test } from "node:test";
import type { Thread } from "./api.ts";
import { buildThreadTree, hasSelected, summarizeDescendants, type ThreadNode } from "./threadTree.ts";

function thread(id: string, parent: string | null, extra: Partial<Thread> = {}): Thread {
  return {
    thread_id: id, parent_thread_id: parent, project_id: "p",
    status: "active", activity: "idle", open_approvals: 0, ...extra,
  } as Thread;
}

const ids = (nodes: ThreadNode[]) => nodes.map((node) => node.thread.thread_id);

test("親が後ろでも兄弟の順を保ち、孫まで集計する。親自身は含めない", () => {
  const roots = buildThreadTree([
    thread("grandchild", "first", { activity: "waiting_approval", open_approvals: 2 }),
    thread("first", "root", { activity: "running", open_approvals: 1 }),
    thread("root", null, { activity: "running", open_approvals: 4 }),
    thread("second", "root"),
  ]);
  assert.deepEqual(ids(roots), ["root"]);
  const [root] = roots;
  assert.deepEqual(ids(root.children), ["first", "second"]);
  assert.deepEqual(ids(root.children[0].children), ["grandchild"]);
  assert.deepEqual(summarizeDescendants(root), { total: 3, active: 2, openApprovals: 3 });
  assert.equal(hasSelected(root, "grandchild"), true);
  assert.equal(hasSelected(root, "root"), false);
  assert.equal(hasSelected(root, null), false);
  assert.equal(hasSelected(root.children[0], "second"), false);
});

test("別の作業場所・アーカイブ・欠落した親の子はルートになる", () => {
  const roots = buildThreadTree([
    thread("other", null, { project_id: "q" }),
    thread("archive", null, { status: "archived" }),
    thread("a", "other"), thread("b", "archive"), thread("c", "missing"),
  ]);
  assert.deepEqual(ids(roots), ["other", "a", "b", "c"]);
});

test("自己参照と循環はルートに戻し、循環外の子を失わない", () => {
  const roots = buildThreadTree([
    thread("child", "a"), thread("a", "b"), thread("b", "c"),
    thread("c", "a"), thread("self", "self"),
  ]);
  assert.deepEqual(ids(roots), ["a", "b", "c", "self"]);
  assert.deepEqual(ids(roots[0].children), ["child"]);
  assert.deepEqual(roots.map((node) => summarizeDescendants(node).total), [1, 0, 0, 0]);
});
