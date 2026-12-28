import assert from "node:assert/strict";
import { test } from "node:test";

import { type Page, type Row, asked, byActor, canWords, listPath, nameNow, oneAtATime, readPages, stateWords, titleOf } from "./jobs.ts";

const row = (ref: string): Row => ({ ref, title: ref, state: "ready", updated_at: "2030-04-01T09:00:00.000Z" });
const page = (refs: string[], next: string | null): Page => ({ state: "read", why: null, page: { items: refs.map(row), limited: next ? 1 : 0, next } });

test("一覧は状態で絞る。目標で絞れるのは作業だけで、下の目標の分も読む", () => {
  const goal = "wmh:goal/1";
  const words = (path: string) => Object.fromEntries(new URL(path, "http://x").searchParams);
  assert.deepEqual(words(listPath("task", "", goal, null)), { kind: "task", state: "draft,ready,in_progress,in_review", goal, depth: "subgoals" });
  assert.deepEqual(words(listPath("question", "all", goal, "次")), { kind: "question", after: "次" });
  assert.deepEqual(words(listPath("goal", "achieved", goal, null)), { kind: "goal", state: "achieved" });
});

test("読み直しは、出したい件数まで読む。途中で読めなければ、読めた分だけを全部のように返さない", async () => {
  const pages: Record<string, Page> = { "": page(["a", "b"], "b"), b: page(["c", "d"], "d"), d: page(["e"], null) };
  const seen: (string | null)[] = [];
  const fetch = async (after: string | null) => (seen.push(after), pages[after ?? ""]!);
  const read = await readPages(fetch, 3);
  assert.equal(read.state === "read" && read.items.map((one) => one.ref).join(""), "abcd");
  assert.equal(read.state === "read" && read.next, "d");
  assert.deepEqual(seen, [null, "b"]);
  const more = await readPages(fetch, 5);
  assert.equal(more.state === "read" && `${more.items.length} ${more.next}`, "5 null");
  pages.b = { state: "unavailable", why: "わけ", page: null };
  assert.deepEqual(await readPages(fetch, 3), { state: "unavailable", why: "わけ" });
});

test("読んでいる間の知らせは、読み終えるのを打ち消さず、終わってから一度だけ読み直す", async () => {
  const done: (() => void)[] = [];
  let runs = 0;
  const load = oneAtATime(() => (runs++, new Promise<void>((end) => done.push(end))));
  const first = load();
  void load();
  void load();
  assert.equal(runs, 1);
  done[0]!();
  await new Promise((next) => setImmediate(next));
  assert.equal(runs, 2);
  done[1]!();
  await first;
  void load();
  assert.equal(runs, 3);
});

test("できることは、記号でなく文で出す。知らない権利は、知らないと書く", () => {
  assert.match(canWords("accept", "wmh:task/1"), /^結果を受け入れる、差し戻す/);
  for (const [right, target] of [["manage", "wmh:goal/1"], ["manage", "wmh:task/1"], ["manage", "wmh:doc/1"], ["plan", "wmh:goal/1"], ["plan", "wmh:task/1"], ["achieve", "wmh:goal/1"], ["answer", "wmh:task/1"], ["own-results", "wmh:task/1"], ["own-results", "wmh:goal/1"]]) {
    assert.doesNotMatch(canWords(right!, target!), /知らない|manage|plan|accept|achieve|answer/);
  }
  assert.match(canWords("shred", "wmh:task/1"), /知らない権利（shred）/);
});

test("任せたものは、担当ごとにまとめる", () => {
  const grant = (id: string, to: string) => ({ id, to, target: "t", right: "plan", from: "f", may_delegate: false, effective: true, at: "" });
  const all = byActor([grant("1", "x"), grant("2", "y"), grant("3", "x")]);
  assert.deepEqual(all.map(([to, some]) => [to, some.map((one) => one.id)]), [["x", ["1", "3"]], ["y", ["2"]]]);
});

test("題は、取得できない、ない、題がないを分ける", () => {
  const ref = "wmh:task/1";
  const of = (status: string, title: string | null) => titleOf(ref, new Map([[ref, { ref, status, title, state: null }]]));
  assert.equal(titleOf(ref, null), "作業（名前を取得できない）");
  assert.equal(of("not_found", null), "作業（今はない）");
  assert.equal(of("ok", null), "作業（題がない）");
  assert.equal(of("ok", "題"), "題");
  assert.equal(stateWords(ref, "in_review"), "受入待ち");
  assert.equal(stateWords(ref, "new_state"), "new_state");
});

test("名前の返事を待つ間は、取得できないと書かない", () => {
  const ref = "wmh:actor/1";
  const known = new Map([[ref, { ref, status: "ok", title: "リード", state: null }]]);
  assert.equal(nameNow(ref, null, "k1"), "担当（読んでいる）");
  // 前の返事（まだ尋ねる参照がなかったときの、空の返事）は、今の返事ではない
  assert.equal(nameNow(ref, { key: "k0", names: new Map() }, "k1"), "担当（読んでいる）");
  assert.equal(nameNow(ref, { key: "k0", names: null }, "k1"), "担当（読んでいる）");
  assert.equal(nameNow(ref, { key: "k0", names: known }, "k1"), "リード");
  assert.equal(nameNow(ref, { key: "k1", names: null }, "k1"), "担当（名前を取得できない）");
});

test("名前は、重ねずに、分けて尋ねる", () => {
  assert.deepEqual(asked(["wmh:task/1", null, "wmh:task/1", "acz:thread/2", "wmh:actor/3"], 1), [["wmh:task/1"], ["wmh:actor/3"]]);
  assert.deepEqual(asked([]), []);
});
