import assert from "node:assert/strict";
import { test } from "node:test";

import {
  type Decision, EMPTY, type Inbox, type Turn, type Turns, actionsOf, changedSince, decisionWords, inputOf, latestFor, marks, nothingOutside, oldestTurns, turnCount, turnKey,
} from "./inbox.ts";

const turn = (part: Partial<Turn> = {}): Turn => ({ kind: "task_review", ref: "wmh:task/A@1", rev: 3, title: "架空の作業", since: "2030-01-01T00:00:00.000Z", ...part });
const read = (items: Turn[] | null, state: Turns["state"] = "read"): Turns => ({ product: "wmh", state, why: null, items, last: null, sending: [] });
const both = { wmh: true, kbp: true };
const decision = (part: Partial<Decision>): Decision =>
  ({ op: "1", product: "wmh", what: "task.return", ref: "wmh:task/A", state: "done", code: null, message: null, trouble: null, at: "", ...part });

test("取得できないことを、ないことにしない", () => {
  const empty: Inbox = { wmh: read([]), kbp: read([]) };
  assert.equal(nothingOutside(empty, both), true);
  assert.equal(turnCount(0, empty, both), "");
  // 読めていないもの、取得できないもの
  for (const one of [undefined, read(null, "unavailable")]) {
    const inbox: Inbox = { wmh: read([]), kbp: one };
    assert.equal(nothingOutside(inbox, both), false);
    assert.equal(turnCount(0, inbox, both), "?");
    assert.equal(turnCount(2, inbox, both), "2?");
  }
  // つないでいない製品は、数えない
  assert.equal(turnCount(1, { wmh: read([turn()]) }, { wmh: true, kbp: false }), "2");
  assert.equal(nothingOutside({ wmh: read([]) }, { wmh: true }), true);
  assert.equal(turnCount(0, { wmh: read([]), kbp: read(null, "unlinked") }, both), "");
});

test("古い順に並べる。代理の記録は、記録ごと", () => {
  const [a, b] = [turn({ since: "2" }), turn({ ref: "kbp:proposal/B@1", since: "1" })];
  assert.deepEqual(oldestTurns([a, b]), [b, a]);
  assert.equal(turnKey(a), "wmh:task/A");
  assert.equal(turnKey({ ...a, record: "R" }), "wmh:task/A R");
  assert.deepEqual(actionsOf("proxy_review"), []);
  assert.deepEqual(actionsOf("question_answer"), ["question.answer"]);
});

test("開いた後に版が変わったら、決めさせない", () => {
  assert.equal(changedSince({ ref: "wmh:task/A", rev: 3 }, turn()), false);
  assert.equal(changedSince({ ref: "wmh:task/A", rev: 2 }, turn()), true);
  assert.equal(changedSince({ ref: "kbp:proposal/B@1", rev: 3 }, turn({ ref: "kbp:proposal/B@2" })), true);
});

test("要るものが足りないと、送らない", () => {
  const form = (part: object) => ({ ...EMPTY, ...part });
  for (const action of ["task.return", "proposal.return", "proposal.reject"] as const) {
    assert.equal(inputOf(action, form({ reason: "  " }), turn(), null), null);
    assert.deepEqual(inputOf(action, form({ reason: "わけ" }), turn(), null), { reason: "わけ" });
  }
  assert.equal(inputOf("question.defer", form({ reason: "わけ" }), turn(), null), null);
  assert.deepEqual(inputOf("question.defer", form({ condition: "来週" }), turn(), null), { condition: "来週" });
  assert.equal(inputOf("question.answer", EMPTY, turn(), null), null);
  assert.deepEqual(inputOf("question.answer", form({ kind: "counter", text: "どれ？" }), turn(), null), { kind: "counter", text: "どれ？" });
  assert.equal(inputOf("question.conclude", EMPTY, turn(), null), null);
  assert.deepEqual(inputOf("question.conclude", form({ choice: 2, text: "残り" }), turn(), null), { choice: 2 });
  assert.deepEqual(inputOf("question.conclude", form({ text: "こう", old: true, scope: "今回" }), turn(), null), { text: "こう", scope: "今回", for_old_target: true });
  assert.deepEqual(inputOf("goal.achieve", EMPTY, turn(), null), {});
  // 受入は、見せた報告を指す。古い版の報告は、今の条件も満たすと示すまで送らない
  assert.equal(inputOf("task.accept", EMPTY, turn(), null), null);
  assert.deepEqual(inputOf("task.accept", EMPTY, turn(), "wmh:report/R"), { report: "wmh:report/R" });
  assert.equal(inputOf("task.accept", EMPTY, turn({ old_version: true }), "wmh:report/R"), null);
  assert.deepEqual(inputOf("task.accept", form({ meets: true }), turn({ old_version: true }), "wmh:report/R"), { report: "wmh:report/R", meets_current: true });
});

test("対象ごとの、最後の判断", () => {
  const all = [decision({ ref: "wmh:task/A", state: "conflict" }), decision({ ref: "wmh:task/A" })];
  assert.equal(latestFor(all, "wmh:task/A@1")?.state, "conflict");
  assert.equal(latestFor(all, "wmh:task/B@1"), null);
  assert.match(decisionWords(decision({ state: "refused", message: "権利がない" })), /差し戻す：断られた（権利がない）/);
  assert.match(decisionWords(decision({ state: "pending", trouble: "返事がない" })), /まだ分からない.*返事がない/);
  assert.match(decisionWords(decision({ state: "pending" })), /結果を待っている/);
  assert.match(decisionWords(decision({ state: "missing", code: "lost" })), /行われた後に/);
  assert.match(decisionWords(decision({ state: "missing", code: "restored" })), /行われたか分からない/);
});

test("送り先に限りがあることを示す", () => {
  assert.deepEqual(marks({ ai: { all: "allow", except: {} }, external: "public" }), []);
  assert.deepEqual(marks({ ai: { all: "allow", except: { codex: "deny" } }, external: "none" }), ["codex に送らない", "外に公開しない"]);
  assert.deepEqual(marks({ ai: { all: "deny" } }), ["どのAIにも送らない"]);
  assert.deepEqual(marks({ ai: { all: "deny", except: { claude: "allow" } }, external: "limited" }), ["claude のほかのAIに送らない", "公開は限られる"]);
});
