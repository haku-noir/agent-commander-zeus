import assert from "node:assert/strict";
import { test } from "node:test";

import type { Decision } from "./inbox.ts";
import { WAYS, aiFrom, allows, formOf, givable, inputOfNew, inputOfEdit, jobWords, lockedLines, presets, heldWords, sameAi, visibilityInput, waysOf } from "./jobacts.ts";

test("状態ごとに、できる操作だけを置く", () => {
  assert.deepEqual(waysOf("task", "draft"), ["task.edit", "task.ready", "task.cancel"]);
  assert.deepEqual(waysOf("task", "in_progress"), ["task.edit", "task.cancel"]);
  assert.deepEqual(waysOf("task", "done"), ["task.correct"]);
  assert.deepEqual(waysOf("task", "cancelled"), ["task.reopen"]);
  assert.deepEqual(waysOf("goal", "candidate"), ["goal.edit", "goal.start", "goal.abandon"]);
  assert.deepEqual(waysOf("goal", "achieved"), ["goal.reopen"]);
  assert.deepEqual(waysOf("question", "resolved"), ["question.reopen"]);
  assert.deepEqual(waysOf("task", "new_state"), []);
});

const task = {
  title: "題", summary: "要点",
  detail: { purpose: "目的", scope: null, conditions: [{ id: "1", text: "甲" }, { id: "2", text: "乙" }], assignee: "wmh:actor/1" },
};

test("直すときは、直した項目だけを送る。消せる項目は空で消し、題は空にできない", () => {
  const before = formOf("task", task);
  assert.equal(inputOfEdit("task", before, before, task), null);
  assert.deepEqual(inputOfEdit("task", before, { ...before, purpose: "新しい目的" }, task), { purpose: "新しい目的" });
  assert.deepEqual(inputOfEdit("task", before, { ...before, summary: "" }, task), { summary: "" });
  assert.equal(inputOfEdit("task", before, { ...before, title: "  " }, task), null);
  assert.deepEqual(inputOfEdit("task", before, { ...before, lines: "甲\n乙\n\n丙 " }, task), { conditions: ["甲", "乙", "丙"] });
  // 空の行を足しただけなら、直していない
  assert.equal(inputOfEdit("task", before, { ...before, lines: "甲\n乙\n" }, task), null);
  assert.deepEqual(inputOfEdit("task", before, { ...before, assignee: "wmh:actor/2" }, task), { assignee: "wmh:actor/2" });
});

test("目標の条件と問いの選択肢は、変えていない行の番号と中身を残す", () => {
  const goal = { title: "目標", detail: { criteria: [{ id: "c1", text: "甲", requires: ["wmh:goal/9"] }] } };
  const before = formOf("goal", goal);
  assert.deepEqual(inputOfEdit("goal", before, { ...before, lines: "甲\n乙" }, goal), { criteria: [{ id: "c1", text: "甲", requires: ["wmh:goal/9"] }, { text: "乙" }] });
  const question = { title: "問い", detail: { text: "本文", options: [{ no: 1, label: "甲", text: "くわしく" }], recommended: 1 } };
  const asked = formOf("question", question);
  assert.deepEqual(inputOfEdit("question", asked, { ...asked, lines: "甲\n乙", recommended: "2" }, question), { options: [{ label: "甲", text: "くわしく" }, { label: "乙" }], recommended: 2 });
  // 選択肢が減って、推奨の番号がなくなれば、送らない
  assert.equal(inputOfEdit("question", asked, { ...asked, lines: "甲", recommended: "2" }, question), null);
});

test("改行を含む条件は、行の欄では直させない", () => {
  assert.equal(lockedLines("task", task), false);
  assert.equal(lockedLines("task", { title: "", detail: { conditions: [{ id: "1", text: "二行の\n条件" }] } }), true);
  assert.equal(lockedLines("task", { title: "", detail: { conditions: [{ id: "1", text: null }] } }), true);
});

test("起票は、書いた項目だけを送る。要るものが欠ければ送れない", () => {
  const form = formOf("task");
  assert.equal(inputOfNew("task", form), null);
  assert.deepEqual(inputOfNew("task", { ...form, title: "題", lines: "甲", goal: "wmh:goal/1", ready: true }), { title: "題", conditions: ["甲"], goals: ["wmh:goal/1"], ready: true });
  assert.equal(inputOfNew("question", { ...formOf("question"), title: "問い" }), null);
  assert.deepEqual(inputOfNew("question", { ...formOf("question"), title: "問い", text: "本文" }), { kind: "decide", title: "問い", text: "本文" });
});

test("任せる権利は、対象の種類で決まる。初めの組は、進め方と、受入", () => {
  assert.deepEqual(givable("goal"), ["plan", "manage", "achieve", "answer"]);
  assert.deepEqual(givable("task"), ["plan", "accept", "manage", "answer"]);
  assert.deepEqual(presets("task").map((one) => one[1]), [["plan"], ["plan", "accept"]]);
  assert.deepEqual(presets("goal").map((one) => one[1]), [["plan"]]);
});

test("公開範囲は、変えた方だけを送る", () => {
  const closed = { all: "allow", except: { codex: "deny" } };
  assert.equal(allows(closed, "codex"), false);
  assert.equal(allows(closed, "claude"), true);
  assert.deepEqual(aiFrom({ claude: true, codex: false }, true), closed);
  assert.deepEqual(aiFrom({ claude: true, codex: false }, false), { all: "deny", except: { claude: "allow" } });
  assert.equal(sameAi(closed, { all: "allow", except: { codex: "deny", claude: "allow" } }), true);
  const before = { ai: closed, external: "none" };
  assert.equal(visibilityInput(before, before, false, ""), null);
  assert.deepEqual(visibilityInput(before, { ...before, external: "public" }, true, " "), { external: "public", linked: true });
  assert.deepEqual(visibilityInput(before, { ai: { all: "deny" }, external: "none" }, false, "わけ"), { ai: { all: "deny" }, reason: "わけ" });
});

test("送った操作の結果は、記号でなく言葉で出す", () => {
  const one = (what: string): Decision => ({ op: "1", product: "wmh", what, ref: "wmh:task/1", state: "pending", code: null, message: null, trouble: null, at: "" });
  for (const what of Object.keys(WAYS)) assert.doesNotMatch(jobWords(one(what)), /[a-z]+\.[a-z]+/);
  assert.equal(jobWords(one("task.cancel")), "中止する：結果を待っている");
  // ほかの画面で別の名前のある操作も、押したボタンの言葉で
  assert.equal(jobWords(one("run.settle")), "不明にする：結果を待っている");
});

test("結果待ちか、控えから戻って消えた判断が残る対象には、次の操作を出さない", () => {
  const one = (state: string, ref = "wmh:task/1", op = "a") => ({ op, product: "wmh" as const, what: "task.edit", ref, state, code: null, message: null, trouble: null, at: "" });
  assert.equal(heldWords([], "wmh:task/1"), null);
  assert.equal(heldWords([one("done"), one("refused", "wmh:task/1", "b")], "wmh:task/1"), null);
  assert.match(heldWords([one("pending")], "wmh:task/1")!, /直す：結果を待っている。結果が分かるまで、次の操作は出さない/);
  // 新しい判断が済んでいても、消えたものが残れば止める。版の付いた参照は、同じ対象
  assert.match(heldWords([one("done"), one("missing", "wmh:task/1@2", "b")], "wmh:task/1")!, /控えから戻った判断が、まだ残っている/);
  assert.equal(heldWords([one("missing", "wmh:task/2")], "wmh:task/1"), null);
});
