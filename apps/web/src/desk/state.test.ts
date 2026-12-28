import assert from "node:assert/strict";
import { test } from "node:test";

import { arrange, banner, heldBack, isStale, loadSeen, lostMarks, read, status, stoppable, unread } from "./state.ts";
import type { Approval, Hold, Talk } from "./types.ts";

const talk = (id: string, part: Partial<Talk> = {}): Talk => ({
  id, title: id, workspace: "w", profile: "p", provider: "claude", model: null, effort: null, rev: 1,
  created_at: "2026-01-01T00:00:00Z", archived_at: null, last_at: null, answered_at: null,
  sent: null, waiting: 0, unknown: 0, approvals: 0, holds: [], link: null, ...part,
});
const hold = (reason: string, until: string | null = null): Hold => ({ reason, peer: null, until });
const seen = { since: "2026-01-02T00:00:00Z", talks: {} };
const clock = () => "15:40";
const told = (part: Partial<Talk>, waiting: Approval[] = []) => {
  const { tone, words, yours } = status(talk("a", part), waiting, seen, clock);
  return [tone, words, yours];
};
const ask = (kind: string, thread = "a"): Approval =>
  ({ id: kind, thread, turn: 1, kind, state: "waiting", answer: null, created_at: "", subject: {}, push: null });

test("利用者が決めるものは、応答中でも、あなたの番になる", () => {
  assert.deepEqual(told({ sent: 1, approvals: 1 }, [ask("run")]), ["you", "実行の許可を待っている", true]);
  assert.deepEqual(told({ approvals: 2 }, [ask("ask"), ask("ask"), ask("run", "b")]), ["you", "問いが2件", true]);
  assert.deepEqual(told({ approvals: 1 }, [ask("push")]), ["you", "pushの確認を待っている", true]);
  assert.deepEqual(told({ approvals: 2 }, [ask("push"), ask("ask")]), ["you", "答え待ち2件", true]);
  // 許可の一覧が届く前でも、行の数で分かる
  assert.deepEqual(told({ approvals: 1 }), ["you", "答え待ち1件", true]);
  assert.deepEqual(told({ unknown: 1 }), ["you", "届いたか分からない", true]);
  for (const reason of ["recovery", "confirm_send", "cannot_start", "round_trip", "too_large"]) {
    assert.equal(told({ holds: [hold(reason)] })[2], true, reason);
  }
  const registering = { name: "n", state: "refused", code: "x", message: "断った", trouble: null };
  assert.deepEqual(told({ holds: [hold("actor_pending")], registering }), ["you", "担当の登録を断られた", true]);
});

test("急がない止まり方は、あなたの番にしない", () => {
  assert.deepEqual(told({ holds: [hold("usage_limit", "x")] }), ["stop", "利用上限 15:40まで", false]);
  assert.deepEqual(told({ holds: [hold("usage_limit")] }), ["stop", "利用上限（戻る時刻が分からない）", false]);
  for (const reason of ["stopped", "materials", "frozen", "actor_pending"]) {
    assert.deepEqual(told({ holds: [hold(reason)] }).filter((one) => one === true), [], reason);
  }
  assert.deepEqual(told({ holds: [hold("something_new")] }), ["stop", "止まっている", false]);
});

test("動いている様子と、待ちの数", () => {
  assert.deepEqual(told({ sent: 1, waiting: 2 }), ["run", "応答中　待ち2", false]);
  assert.deepEqual(told({ holds: [hold("stopped")], link: { now: "stopping", kept: null, running: null } }), ["run", "止めている途中", false]);
  assert.deepEqual(told({ link: { now: "idle", kept: "working", running: 1 } }), ["none", "裏の処理が動いている", false]);
  assert.deepEqual(told({ waiting: 1 }), ["none", "待ち1", false]);
  assert.deepEqual(told({}), ["none", "", false]);
});

test("返事を読んだかは、このブラウザで覚える", () => {
  const old = talk("a", { answered_at: "2026-01-01T12:00:00Z" });
  const fresh = talk("a", { answered_at: "2026-01-03T12:00:00.123456Z" });
  assert.equal(unread(old, seen), false, "初めて開く前の返事");
  assert.equal(unread(fresh, seen), true);
  assert.equal(status(fresh, [], seen, clock).words, "新しい返事");
  const after = read(fresh, seen);
  assert.equal(unread(fresh, after), false);
  assert.equal(read(fresh, after), after, "変わらなければ、同じもの");
  const later = talk("a", { answered_at: "2026-01-04T00:00:00Z" });
  assert.equal(unread(later, after), true);
  assert.deepEqual(loadSeen(JSON.stringify(after), "x"), after);
  for (const broken of [null, "", "{", "{}", '{"since":1}']) assert.deepEqual(loadSeen(broken, "now"), { since: "now", talks: {} });
});

test("一覧は、あなたの番を上にまとめ、組の中は最後に入力した順", () => {
  const talks = [
    talk("old", { last_at: "2026-01-01T01:00:00Z" }),
    talk("mine", { last_at: "2026-01-01T02:00:00Z", unknown: 1 }),
    talk("new", { last_at: "2026-01-01T03:00:00Z", title: "写真の日付" }),
    talk("made", { created_at: "2026-01-01T02:30:00Z" }),
    talk("put-away", { archived_at: "2026-01-02T00:00:00Z" }),
  ];
  const yours = (one: Talk) => one.unknown > 0;
  const shown = (narrow: string) => arrange(talks, narrow, yours).map((group) => [group.heading, group.talks.map((one) => one.id)]);
  assert.deepEqual(shown(""), [["あなたの番", ["mine"]], ["ほかの会話", ["new", "made", "old"]]]);
  // 組の見出しは、分ける相手があるときだけ
  assert.deepEqual(shown("日付"), [[null, ["new"]]]);
  assert.deepEqual(shown("ない題"), []);
});

test("止めている理由ごとに、次にできることを示す。外せないものには、外すボタンを出さない", () => {
  const actions = (reason: string, part: Partial<Talk> = {}, until: string | null = null) =>
    banner(talk("a", part), hold(reason, until), clock).actions.map((one) => one.do);
  assert.deepEqual(actions("stopped"), ["release"]);
  assert.deepEqual(actions("usage_limit"), ["switch", "release"]);
  assert.deepEqual(actions("materials"), []);
  assert.deepEqual(actions("too_large"), ["switch"]);
  assert.deepEqual(actions("frozen"), ["workspaces"]);
  assert.deepEqual(actions("actor_pending"), ["actor", "release"]);
  assert.match(banner(talk("a"), hold("usage_limit", "x"), clock).detail, /15:40に解けたら/);
  assert.match(banner(talk("a"), hold("usage_limit"), clock).detail, /自動では続けない/);
  const registering = { name: "n", state: "refused", code: "x", message: "同じ名前がある", trouble: null };
  const refused = banner(talk("a", { registering }), hold("actor_pending"), clock);
  assert.deepEqual([refused.tone, refused.title, refused.detail], ["you", "担当の登録を断られた", "同じ名前がある"]);
  const slow = banner(talk("a", { registering: { ...registering, state: "pending", trouble: "返事がない" } }), hold("actor_pending"), clock);
  assert.equal(slow.detail, "まだ登録できていない（返事がない）。送り直している。登録できるまで、最初の応答を始めない。");
});

test("ある番から後が送れなくなったら、範囲を選び直すか、ほかに替える", () => {
  const why = "この会話の Turn 9 から後に、claude に送れない内容がある。";
  const found = banner(talk("a"), hold("confirm_send"), clock, { why, inputs: [], known: true });
  assert.deepEqual([found.tone, found.title], ["you", "今のプロバイダに送れなくなった"]);
  assert.match(found.detail, /^9番から後.*送れない内容/);
  // 確かめられないだけなら、送れないとは言わない
  const unsure = banner(talk("a"), hold("confirm_send"), clock, { why, inputs: [], known: false });
  assert.equal(unsure.title, "今のプロバイダに送ってよいか確かめられない");
  assert.match(unsure.detail, /^9番から後.*確かめられない内容/);
  assert.deepEqual(found.actions.map((one) => one.do === "switch" && one.to), ["same", "other"]);
  // 番号が分からないときは、確かめ直すことも選べる
  assert.deepEqual(banner(talk("a"), hold("confirm_send"), clock, { why: "届いたものを送れない", inputs: [] }).actions.map((one) => one.do), ["switch", "switch", "release"]);
});

test("止めるものがないときは、停止を出さない", () => {
  assert.equal(stoppable(talk("a"), []), false);
  assert.equal(stoppable(talk("a"), [{ state: "completed", preparing: false }]), false);
  for (const part of [{ sent: 1 }, { waiting: 1 }, { holds: [hold("usage_limit")] }, { link: { now: "answering" as const, kept: null, running: 0 } }]) {
    assert.equal(stoppable(talk("a", part), []), true, JSON.stringify(part));
  }
  assert.equal(stoppable(talk("a"), [{ state: "waiting", preparing: true }]), true);
});

test("起動後の確認待ちは、止めたわけを出す", () => {
  const detail = (why?: string) => banner(talk("a"), { ...hold("recovery"), why }, clock).detail;
  assert.equal(detail("crashed"), "続けて落ちたので、止めた。何が届いたかを確かめてから、続ける。");
  assert.equal(detail("restored"), "控えから戻したので、止めた。何が届いたかを確かめてから、続ける。");
  assert.equal(detail(), "何が届いたかを確かめてから、続ける。");
});

test("控えや落ちた後の文は、今も止まっている会話があるときだけ", () => {
  const held = (why: string, part: Partial<Talk> = {}) => talk(why, { holds: [{ ...hold("recovery"), why }], ...part });
  assert.equal(heldBack([talk("a"), talk("b", { holds: [hold("usage_limit")] })]), null);
  assert.equal(heldBack([held("restored", { archived_at: "2030-01-01T00:00:00.000Z" })]), null);
  assert.equal(heldBack([held("restored"), held("crashed"), held("restored")]),
    "控えから戻したので、2件の会話を、確かめるまで止めています。続けて落ちたので、1件の会話を、確かめるまで止めています。");
});

test("消したか、控えから戻したら、前に読んだものを捨てる", () => {
  const before = { generation: "a", erased: { words: 1, places: 2 } };
  assert.equal(isStale(before, structuredClone(before)), false);
  assert.equal(isStale(before, { ...before, generation: "b" }), true);
  assert.equal(isStale(before, { ...before, erased: { words: 2, places: 2 } }), true);
  assert.equal(isStale(before, { ...before, erased: { words: 1, places: 3 } }), true);
});

test("失われた番号の印は、次の応答の前に置く。前を読んでいなければ、その分は出さない", () => {
  const lost = [{ first: 2, last: 2 }, { first: 5, last: 9 }, { first: 12, last: 12 }];
  assert.deepEqual(lostMarks(lost, [1, 3, 4, 10], false), [
    { before: 3, words: "2番は、控えから戻して失われた。" },
    { before: 10, words: "5〜9番は、控えから戻して失われた。" },
    { before: null, words: "12番は、控えから戻して失われた。" },
  ]);
  assert.deepEqual(lostMarks(lost, [4, 10], true).map((one) => one.before), [10, null]);
  // 失われた番号の行が残っていれば、その前に置く
  assert.equal(lostMarks([{ first: 2, last: 2 }], [1, 2, 3], false)[0].before, 2);
});
