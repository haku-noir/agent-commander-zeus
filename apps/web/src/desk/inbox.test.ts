import assert from "node:assert/strict";
import { test } from "node:test";

import {
  type Decision, EMPTY, type Inbox, type Turn, type Turns, actionsOf, changedSince, decisionWords, heldBy, inputOf, latestFor, look, marks, nothingOutside, oldestTurns, reloaded, turnCount, turnKey, written,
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
  assert.deepEqual(actionsOf("proxy_review"), ["review.confirm", "review.cancel"]);
  assert.deepEqual(actionsOf("question_answer"), ["question.answer"]);
});

test("開いた後に版が変わったら、決めさせない", () => {
  const shown = (rev: number, now: Turn, row = turn()) => changedSince({ ref: row.ref, rev }, row, now);
  assert.equal(shown(3, turn()), false);
  assert.equal(shown(2, turn()), true);
  assert.equal(shown(3, turn({ ref: "kbp:proposal/B@2" }), turn({ ref: "kbp:proposal/B@1" })), true);
  // 欄を作った行と、出す操作や送る中身が変わるとき
  for (const part of [{ kind: "question_judge" }, { old_version: true }, { target_changed: true }]) assert.equal(shown(3, turn(part)), true);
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
  assert.deepEqual(inputOf("question.conclude", form({ text: "こう", old: true, scope: "今回" }), turn(), null), { text: "こう", scope: "今回", for_old_target: true });
  // 選択肢があれば、番号か「文で決める」を選ぶまで送らない。見せていない番号は送らない
  const choose = (part: object) => inputOf("question.conclude", form(part), turn(), null, [1, 2]);
  assert.equal(choose({ text: "残り" }), null);
  assert.equal(choose({ choice: 3 }), null);
  assert.equal(choose({ choice: "text" }), null);
  assert.deepEqual(choose({ choice: 2, text: "残り" }), { choice: 2 });
  assert.deepEqual(choose({ choice: "text", text: "こう" }), { text: "こう" });
  assert.deepEqual(inputOf("goal.achieve", EMPTY, turn(), null), {});
  // 代理の記録は、記録の番号で指す。取り消すには、わけが要る
  const proxy = turn({ kind: "proxy_review", record: "R" });
  assert.deepEqual(inputOf("review.confirm", EMPTY, proxy, null), { record: "R" });
  assert.equal(inputOf("review.cancel", EMPTY, proxy, null), null);
  assert.deepEqual(inputOf("review.cancel", form({ reason: "まだ" }), proxy, null), { record: "R", reason: "まだ" });
  // 受入は、見せた報告を指す。古い版の報告は、今の条件も満たすと示すまで送らない
  assert.equal(inputOf("task.accept", EMPTY, turn(), null), null);
  assert.deepEqual(inputOf("task.accept", EMPTY, turn(), "wmh:report/R"), { report: "wmh:report/R" });
  assert.equal(inputOf("task.accept", EMPTY, turn({ old_version: true }), "wmh:report/R"), null);
  assert.deepEqual(inputOf("task.accept", form({ meets: true }), turn({ old_version: true }), "wmh:report/R"), { report: "wmh:report/R", meets_current: true });
});

test("送る位置は、対象と同じ返事のもの。受入は、報告より先に読んだ作業の方", async () => {
  type Item = { detail?: { report_in_review?: string } };
  const replies: Record<string, [string | null, Item]> = {
    "wmh:task/A@1": ["作業の位置", { detail: { report_in_review: "wmh:report/R" } }], "wmh:report/R": ["報告の位置", {}], "wmh:question/Q@1": [null, {}],
  };
  const open = async (ref: string) => ({ state: "read" as const, why: null, position: replies[ref][0], item: replies[ref][1] });
  assert.equal((await look(open, turn())).position, "作業の位置");
  // 変化を扱えない版の `null` は、そのまま
  assert.equal((await look(open, turn({ kind: "question_decide", ref: "wmh:question/Q@1" }))).position, null);
});

test("読み直した後は、選び直す。書いた文は残る", () => {
  const before = { ...EMPTY, choice: 1, meets: true, old: true, text: "こう", reason: "わけ" };
  assert.deepEqual(reloaded(before), { ...EMPTY, text: "こう", reason: "わけ" });
  assert.equal(written(reloaded(before)), true);
  assert.equal(written({ ...EMPTY, choice: 2, note: "  " }), false);
});

test("終わっていない判断は、同じ対象を止める。結果待ちと、控えから戻ったものは、言い分ける", () => {
  const lost = decision({ ref: "wmh:task/A@1", state: "missing" });
  assert.equal(heldBy([lost], "wmh:task/B@1"), null);
  assert.match(heldBy([lost], "wmh:task/A@2")!, /控えから戻った/);
  assert.match(heldBy([lost, decision({ ref: "wmh:task/A", state: "pending" })], "wmh:task/A@1")!, /結果がまだ分からない/);
});

test("対象ごとの、最後の判断", () => {
  const all = [decision({ ref: "wmh:task/A", state: "conflict" }), decision({ ref: "wmh:task/A" })];
  assert.equal(latestFor(all, "wmh:task/A@1")?.state, "conflict");
  assert.equal(latestFor(all, "wmh:task/B@1"), null);
  // 代理の記録を確かめた結果は、その記録の行にだけ出す
  const reviewed = [decision({ what: "review.confirm", record: "R" })];
  assert.equal(latestFor(reviewed, "wmh:task/A@1"), null);
  assert.equal(latestFor(reviewed, "wmh:task/A@1", "S"), null);
  assert.equal(latestFor(reviewed, "wmh:task/A@1", "R")?.what, "review.confirm");
  assert.match(decisionWords(reviewed[0]), /^代理の記録を認める：行われた$/);
  assert.match(decisionWords(decision({ state: "refused", message: "権利がない" })), /差し戻す：断られた（権利がない）/);
  assert.match(decisionWords(decision({ state: "pending", trouble: "返事がない" })), /まだ分からない.*返事がない/);
  assert.match(decisionWords(decision({ state: "pending" })), /結果を待っている/);
  assert.match(decisionWords(decision({ state: "conflict", code: "resync" })), /見た後に、WMHが控えから戻ったので、行われなかった/);
  assert.match(decisionWords(decision({ state: "conflict" })), /見た後に変わっていたので/);
  assert.match(decisionWords(decision({ state: "missing", code: "lost" })), /行われた後に/);
  assert.match(decisionWords(decision({ state: "missing", code: "restored" })), /行われたか分からない/);
});

test("送り先に限りがあることを示す", () => {
  assert.deepEqual(marks({ ai: { all: "allow", except: {} }, external: "public" }), []);
  assert.deepEqual(marks({ ai: { all: "allow", except: { codex: "deny" } }, external: "none" }), ["Codexに送らない", "外に公開しない"]);
  assert.deepEqual(marks({ ai: { all: "deny" } }), ["どのAIにも送らない"]);
  assert.deepEqual(marks({ ai: { all: "deny", except: { claude: "allow" } }, external: "limited" }), ["ClaudeのほかのAIに送らない", "公開は限られる"]);
  // 知らない名前は、そのまま出す
  assert.deepEqual(marks({ ai: { all: "allow", except: { newai: "deny" } } }), ["newaiに送らない"]);
});
