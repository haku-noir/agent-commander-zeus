import assert from "node:assert/strict";
import { test } from "node:test";

import { type Decision, decisionWords } from "./inbox.ts";
import { NOT_JUDGING, WAYS, aiFrom, allows, assessTrouble, inputOfAssess, judgingNow, withRef, formOf, givable, inputOfNew, inputOfEdit, lockedLines, lineNotes, opensWords, presets, heldWords, recommendedLine, recommendedOf, recommendedTrouble, sameAi, unknownAi, visibilityInput, waysOf } from "./jobacts.ts";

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
  assert.deepEqual(inputOfEdit("goal", before, { ...before, lines: "甲\n乙" }, goal), { criteria: [{ id: "c1", text: "甲" }, { text: "乙" }] });
  const question = { title: "問い", detail: { text: "本文", options: [{ no: 1, label: "甲", text: "くわしく" }], recommended: 1 } };
  const asked = formOf("question", question);
  assert.deepEqual(inputOfEdit("question", asked, { ...asked, lines: "甲\n乙", recommended: "2" }, question), { options: [{ label: "甲", text: "くわしく" }, { label: "乙" }], recommended: 2 });
});

const tied = { title: "目標", detail: { criteria: [{ id: "c1", text: "甲", requires: ["wmh:goal/9", "wmh:goal/8"] }, { id: "c2", text: "乙", requires: [] }, { id: "c3", text: "丙", requires: ["wmh:goal/7"] }] } };

test("条件の文を直しても、同じ条件のまま。結んだ目標を外す書き方をしない", () => {
  const before = formOf("goal", tied);
  const now = { ...before, lines: "甲を直した\n乙\n丙" };
  assert.deepEqual(inputOfEdit("goal", before, now, tied), { criteria: [{ id: "c1", text: "甲を直した" }, { id: "c2", text: "乙" }, { id: "c3", text: "丙" }] });
  assert.deepEqual(lineNotes("goal", before, now, tied), [{ words: "「甲」は「甲を直した」に書き直す。結んだ目標2件は、そのまま付く", refs: ["wmh:goal/9", "wmh:goal/8"] }]);
  // 並べ替えは、文で結ぶ。知らせることはない
  const moved = { ...before, lines: "丙\n甲\n乙" };
  assert.deepEqual(inputOfEdit("goal", before, moved, tied), { criteria: [{ id: "c3", text: "丙" }, { id: "c1", text: "甲" }, { id: "c2", text: "乙" }] });
  assert.deepEqual(lineNotes("goal", before, moved, tied), []);
});

test("結んだ目標のある条件を消すなら、送る前に出す", () => {
  const before = formOf("goal", tied);
  assert.deepEqual(lineNotes("goal", before, { ...before, lines: "甲\n乙" }, tied), [{ words: "「丙」を消すと、この条件に結んだ目標1件も外れる", refs: ["wmh:goal/7"] }]);
  assert.deepEqual(lineNotes("goal", before, { ...before, lines: "甲\n丙" }, tied), []);
  assert.deepEqual(lineNotes("goal", before, before, tied), []);
});

test("同じ文の行が二つあっても、同じ番号を二度送らない", () => {
  const twice = { title: "目標", detail: { criteria: [{ id: "c1", text: "甲" }, { id: "c2", text: "甲" }] } };
  const before = formOf("goal", twice);
  assert.deepEqual(inputOfEdit("goal", before, { ...before, lines: "甲\n甲\n甲" }, twice), { criteria: [{ id: "c1", text: "甲" }, { id: "c2", text: "甲" }, { text: "甲" }] });
  // 片方を直したら、直していない方は、元の番号のまま
  assert.deepEqual(inputOfEdit("goal", before, { ...before, lines: "乙\n甲" }, twice), { criteria: [{ id: "c1", text: "乙" }, { id: "c2", text: "甲" }] });
});

const chosen = { title: "問い", detail: { text: "本文", options: [{ no: 1, label: "甲", text: "甲の説明" }, { no: 2, label: "乙" }, { no: 3, label: "丙" }], recommended: 2 } };

test("選択肢の文を直しても、説明は消えない", () => {
  const before = formOf("question", chosen);
  const now = { ...before, lines: "甲を直した\n乙\n丙" };
  assert.deepEqual(inputOfEdit("question", before, now, chosen), { options: [{ label: "甲を直した", text: "甲の説明" }, { label: "乙" }, { label: "丙" }], recommended: 2 });
  assert.deepEqual(lineNotes("question", before, now, chosen), [{ words: "「甲」は「甲を直した」に書き直す。説明は、そのまま付く", refs: [] }]);
});

test("選択肢を変えたら、推奨していた選択肢の、今の番号を一緒に送る", () => {
  const before = formOf("question", chosen);
  assert.equal(recommendedOf(before, chosen), "2");
  assert.equal(inputOfEdit("question", before, before, chosen), null);
  // 甲を消すと、乙は一番になる
  const cut = { ...before, lines: "乙\n丙" };
  assert.equal(recommendedOf(cut, chosen), "1");
  assert.equal(recommendedLine(cut, chosen), "乙");
  assert.deepEqual(inputOfEdit("question", before, cut, chosen), { options: [{ label: "乙" }, { label: "丙" }], recommended: 1 });
  // 推奨していた選択肢の文を直しても、同じ選択肢
  const reworded = { ...before, lines: "甲\n乙を直した\n丙" };
  assert.equal(recommendedLine(reworded, chosen), "乙を直した");
  assert.equal((inputOfEdit("question", before, reworded, chosen) as { recommended: number }).recommended, 2);
});

test("推奨していた選択肢がなくなれば、選び直してもらう。外すことはできない", () => {
  const before = formOf("question", chosen);
  const gone = { ...before, lines: "甲" };
  assert.equal(recommendedOf(gone, chosen), "");
  assert.equal(recommendedTrouble(gone, chosen), "推奨していた「乙」がなくなった。推奨の番号を選び直す。");
  assert.equal(inputOfEdit("question", before, gone, chosen), null);
  assert.deepEqual(inputOfEdit("question", before, { ...gone, recommended: "1" }, chosen), { options: [{ label: "甲", text: "甲の説明" }], recommended: 1 });
  assert.equal(recommendedTrouble({ ...before, recommended: "" }, chosen), "推奨は外せない。どれかの番号を書く。");
  assert.equal(inputOfEdit("question", before, { ...before, title: "直した題", recommended: "" }, chosen), null);
  assert.equal(recommendedTrouble({ ...before, recommended: "4" }, chosen), "推奨の番号は、1から3までの数字で書く。");
  // 選択肢をすべて消すと、推奨もなくなる
  assert.deepEqual(inputOfEdit("question", before, { ...before, lines: "" }, chosen), { options: [] });
});

test("起票で、選択肢にない番号を書いたら、送れない。わけを出す", () => {
  const form = { ...formOf("question"), title: "問い", text: "本文", lines: "甲\n乙" };
  assert.deepEqual(inputOfNew("question", { ...form, recommended: "2" }), { kind: "decide", title: "問い", text: "本文", options: [{ label: "甲" }, { label: "乙" }], recommended: 2 });
  assert.equal(inputOfNew("question", { ...form, recommended: "3" }), null);
  assert.equal(recommendedTrouble({ ...form, recommended: "3" }), "推奨の番号は、1から2までの数字で書く。");
  assert.equal(recommendedTrouble({ ...form, lines: "", recommended: "1" }), "選択肢がないので、推奨の番号は書けない。");
  assert.equal(recommendedTrouble(form), null);
});

test("担当を「決めない」にしたら、外すと伝える", () => {
  const before = formOf("task", task);
  assert.deepEqual(inputOfEdit("task", before, { ...before, assignee: "" }, task), { assignee: null });
});

test("条件の評価は、結果を選ぶまで送れない。「満たした」には根拠が要り、子の目標がある条件では省ける", () => {
  const plain = { id: "c1", text: "甲" };
  const parent = { id: "c2", text: "乙", requires: ["wmh:goal/1"] };
  const met = { criterion: "c1", result: "met" };
  assert.equal(inputOfAssess({ ...NOT_JUDGING, criterion: "c1" }, plain), null);
  assert.equal(inputOfAssess(met, undefined), null);
  assert.equal(inputOfAssess(met, plain), null);
  assert.equal(assessTrouble(met, plain), "「満たした」には、根拠が要る。");
  assert.deepEqual(inputOfAssess({ ...met, evidence: " wmh:report/1 \n\nwmh:report/1\n", note: " " }, plain), { criterion: "c1", result: "met", evidence: ["wmh:report/1"] });
  assert.deepEqual(inputOfAssess({ criterion: "c2", result: "met" }, parent), { criterion: "c2", result: "met" });
  assert.deepEqual(inputOfAssess({ criterion: "c1", result: "unmet", note: "まだ" }, plain), { criterion: "c1", result: "unmet", note: "まだ" });
  assert.equal(assessTrouble({ criterion: "c1", result: "unknown" }, plain), null);
});

test("前の評価の根拠とメモは、欄に残す。消したら、送らない", () => {
  const judged = { id: "c1", text: "甲", result: "met", evidence: ["wmh:report/1"], note: "前のメモ", assessed_by: "wmh:actor/1" };
  const typed = { criterion: "c1", result: "unmet" };
  assert.deepEqual(judgingNow(typed, judged), { evidence: "wmh:report/1", note: "前のメモ" });
  assert.deepEqual(inputOfAssess(typed, judged), { criterion: "c1", result: "unmet", evidence: ["wmh:report/1"], note: "前のメモ" });
  assert.deepEqual(inputOfAssess({ ...typed, evidence: "", note: "" }, judged), { criterion: "c1", result: "unmet" });
  assert.equal(withRef("wmh:report/1", "wmh:report/2", true), "wmh:report/1\nwmh:report/2");
  assert.equal(withRef("wmh:report/1\nwmh:report/2", "wmh:report/1", false), "wmh:report/2");
  assert.equal(withRef("wmh:report/1", "wmh:report/1", true), "wmh:report/1");
  assert.deepEqual(waysOf("goal", "active"), ["goal.edit", "goal.assess", "goal.abandon"]);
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
  assert.deepEqual(aiFrom({ claude: true, codex: false }, true, closed), closed);
  assert.deepEqual(aiFrom({ claude: true, codex: false }, false, closed), { all: "deny", except: { claude: "allow" } });
  assert.equal(sameAi(closed, { all: "allow", except: { codex: "deny", claude: "allow" } }), true);
  const before = { ai: closed, external: "none" };
  assert.equal(visibilityInput(before, before, false, ""), null);
  assert.deepEqual(visibilityInput(before, { ...before, external: "public" }, true, " "), { external: "public", linked: true });
  assert.deepEqual(visibilityInput(before, { ai: { all: "deny" }, external: "none" }, false, "わけ"), { ai: { all: "deny" }, reason: "わけ" });
});

test("公開が緩む先は、ほかの画面と同じ呼び名で出す", () => {
  assert.equal(opensWords(["external", "other", "codex"]), "外への公開、これから増えるAI、Codex");
});

test("画面の知らないAIの指定は、そのまま残す", () => {
  const had = { all: "allow", except: { other_ai: "deny", codex: "deny" } };
  assert.deepEqual(unknownAi(had, ["claude", "codex"]), [["other_ai", "deny"]]);
  const same = aiFrom({ claude: true, codex: false }, true, had);
  assert.equal(sameAi(had, same), true);
  // 外への公開だけを変えても、「送らない」は消えない
  assert.deepEqual(visibilityInput({ ai: had, external: "none" }, { ai: same, external: "public" }, false, ""), { external: "public" });
  assert.deepEqual(aiFrom({ claude: true, codex: true }, true, had), { all: "allow", except: { other_ai: "deny" } });
  assert.deepEqual(aiFrom({ claude: false, codex: false }, false, had), { all: "deny", except: { other_ai: "deny" } });
});

test("送った操作の結果は、記号でなく言葉で出す", () => {
  const one = (what: string): Decision => ({ op: "1", product: "wmh", what, ref: "wmh:task/1", state: "pending", code: null, message: null, trouble: null, at: "" });
  for (const what of Object.keys(WAYS)) assert.doesNotMatch(decisionWords(one(what)), /[a-z]+\.[a-z]+/);
  assert.equal(decisionWords(one("task.cancel")), "中止する：結果を待っている");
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
