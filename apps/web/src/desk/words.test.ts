import assert from "node:assert/strict";
import { test } from "node:test";

import { clock, noticeText, noticeTitle, noticeWords, readable, sourceWords, toolWords, unconfirmedWords, actorWords } from "./words.ts";

test("知らせは、内部の名前を出さず、知らない種類でも壊れない", () => {
  const kinds = [
    "turn_ended", "push_ended", "push_not_scanned", "process_remains", "mismatch", "limit_not_resumed", "cannot_start", "too_large",
    "confirm_send", "agent", "left_behind", "rescued", "self_stopped", "value_file_unread", "owner_failed", "repository_replaced",
    "freeze_incomplete", "freeze_left", "worktree_left", "round_trip", "cycle", "restored", "provider_switched", "provider_not_switched",
    "actor_refused", "actor_free", "task_unchecked", "ruling_without_talk", "awaited_hidden", "decision_not_made", "erased_unchecked", "erased_files_left", "erasure_unfinished", "decisions_lost", "actor_lost", "ruling_hidden", "ruling_vanished", "awaited_lost", "outside_lost", "restored_unread", "restored_unsure", "visibility_pending", "values_unconfirmed", "values_late", "source_redacted", "source_lost", "backup_failed", "backup_partial", "backup_unusable", "backup_broken",
  ];
  const body = { turn: 9, from: "claude", to: "codex", why: "in_a_row", text: "読んでください", backup_at: "2026-01-01T00:00:00Z", unsure: {} };
  for (const kind of [...kinds, "something_new", "toString"]) {
    // 起動できないわけなどは、サーバーが文で書く。ほかの `why` は記号
    const sentence = ["cannot_start", "too_large", "confirm_send"].includes(kind);
    const said = `${noticeWords(kind)} ${noticeText(kind, sentence ? { why: "codex の Turn 3 を送れない" } : body) ?? ""}`;
    assert.doesNotMatch(said, /[a-z]+_[a-z]|claude|codex/, `${kind}: ${said}`);
    assert.equal(noticeWords(kind).includes("知らない種類"), !kinds.includes(kind), kind);
    for (const broken of [null, "文字", { turn: "x", why: 1 }]) assert.doesNotThrow(() => noticeText(kind, broken));
  }
  assert.equal(noticeText("provider_switched", body), "9番でClaudeの利用上限に達したので、Codexに替えて続けた。");
  assert.equal(readable("この会話の Turn 9 から後に、codex に送れない（Turn 2〜4）"), "この会話の9番から後に、Codexに送れない（2〜4番）");
});

test("時刻は、今日と昨日を短く書き、読めなければそう書く", () => {
  const now = new Date(2026, 0, 3, 12, 0);
  assert.equal(clock(new Date(2026, 0, 3, 9, 5).toISOString(), now), "09:05");
  assert.equal(clock(new Date(2026, 0, 2, 23, 59).toISOString(), now), "昨日");
  assert.equal(clock(new Date(2026, 0, 1, 0, 0).toISOString(), now), "1/1");
  for (const none of [null, undefined, "", "x"]) assert.equal(clock(none, now), "時刻は取得できない");
});

test("道具の呼び出しは、種類ごとに数える", () => {
  assert.equal(toolWords(["Read", "Grep", "Edit", "Bash", "apply_patch", "mcp__x__y"]), "道具を6回使った（読む 2、書き換え 2、コマンド 1、そのほか 1）");
});

test("値を確かめ直せなかったものは、取り消されたのではなく、確かめられないと言う", () => {
  const words = unconfirmedWords({ product: "wmh", count: 2, oldest: null });
  assert.equal(words, "WMHの2件は、今の値を確かめられない。最後に確かめた値で見ている（いつ確かめたかは分からない）。");
  assert.doesNotMatch(words, /取り消|削除|消えた/);
  assert.match(unconfirmedWords({ product: "kbp", count: 1, oldest: "2026-01-02T03:04:00Z" }), /^KBPの1件.*いちばん古いのは/);
});

test("控えから戻した後の知らせは、すべきことと、値がいつのものかを言う", () => {
  assert.match(noticeText("restored", { changed: ["path_rules"] }) ?? "", /登録し直す/);
  assert.doesNotMatch(noticeText("restored", { changed: ["settings"] }) ?? "", /登録し直す/);
  assert.match(noticeText("restored_unread", { product: "kbp" }) ?? "", /^KBPの値/);
  for (const kind of ["restored_unsure", "visibility_pending"]) {
    const message = noticeText(kind, { product: "kbp", count: 1, refs: ["kbp:knowledge/1@1"] }) ?? "";
    assert.match(message, /^KBPの公開範囲を確認中/);
    assert.doesNotMatch(message, /kbp:|1件/);
  }
  assert.match(noticeText("decision_not_made", { product: "wmh", ref: "wmh:task/1", state: "conflict" }) ?? "", /^wmh:task\/1.*決め直す/);
  assert.match(noticeText("decision_not_made", { product: "wmh", what: "actor.retire", ref: "wmh:actor/1", state: "refused" }) ?? "", /活動の終わり.*保管は済んでいる/);
  assert.match(noticeText("decision_not_made", { product: "wmh", ref: "wmh:task/1", state: "missing" }) ?? "", /WMHが控えから戻った/);
  assert.match(noticeText("decision_not_made", { product: "kbp", ref: "kbp:proposal/1@1", state: "refused" }) ?? "", /KBPに断られた/);
  assert.match(noticeText("erased_unchecked", { thread: "x", unread: [{ product: "kbp", why: "混んでいる" }] }) ?? "", /KBP（混んでいる）.*残っているかも/);
  assert.match(noticeText("ruling_vanished", { product: "wmh", ref: "wmh:question/1" }) ?? "", /^wmh:question\/1.*WMHを控えから/);
  assert.match(noticeText("outside_lost", { product: "wmh", count: 1, items: [{ ref: "wmh:doc/1@2", title: "架空", at: "2030-01-02T00:00:00Z" }] }) ?? "", /1件.*「架空」wmh:doc\/1@2.*1\/2/);
  assert.match(noticeText("outside_lost", { product: "wmh", count: 3, shut: 2, items: [] }) ?? "", /3件.*うち2件は.*どのAIにも送らない/);
  assert.match(noticeText("values_unconfirmed", { product: "wmh", count: 2, oldest: "2030-01-02T00:00:00Z" }) ?? "", /^WMHの2件.*1\/2/);
});

test("送れない元は、渡したものと、エージェントが読んだものを分けて言う", () => {
  assert.equal(sourceWords({ turn: 3, title: "見積り" }), "3番　渡した「見積り」");
  assert.equal(sourceWords({ turn: 3, title: "送らない場所：Z:/work/closed", opened: true }), "3番　エージェントが読んだ「送らない場所：Z:/work/closed」");
});

test("送れないと分かって止めた知らせは、確かめられないと言わない", () => {
  assert.equal(noticeTitle("confirm_send", { known: true }), "送れないものがあるので、止めた");
  assert.equal(noticeTitle("confirm_send", { known: false }), "送ってよいか確かめられない");
  assert.equal(noticeTitle("turn_ended", { known: true }), "応答が途中で終わった");
});

test("名前のない担当は、見分けられるものを添える", () => {
  assert.equal(actorWords({ ref: "wmh:actor/000000000000000000000000A1", name: "実装担当2" }), "実装担当2");
  const nameless = actorWords({ ref: "wmh:actor/000000000000000000000000A1", name: null, last: "2030-01-01T10:00:00.000Z" });
  assert.match(nameless, /^名前は取得できない（末尾 0000A1、最後に使った .+）$/);
});

test("控えから戻した知らせは、失われた数と、ここには出ない分を言う", () => {
  const nothing = noticeText("restored", {}) ?? "";
  assert.doesNotMatch(nothing, /ACZで失われたもの/);
  assert.match(nothing, /WMHとKBPも一緒に戻したときに失われる分は/);
  const some = noticeText("restored", { lost_turns: { count: 2 }, lost_threads: { count: 0 }, lost_results: { count: 1 } }) ?? "";
  assert.match(some, /ACZで失われたもの：会話の中の番号の抜け2か所（その場所に印がある）、操作の結果1件。/);
});

test("読み終えていない知らせは、製品と、残る数か、分からないことと、読み直し続けることを出す", () => {
  const said = (count: number | null) => noticeText("values_late", { product: "wmh", count, checked_at: null })!;
  assert.match(said(1), /^WMHの1件を、まだ確かめ直せていない。/);
  assert.match(said(null), /^WMHの分を、まだ確かめ直せていない（残りの数は分からない）。/);
  assert.match(said(null), /自動で読み直し続ける/);
});
