import assert from "node:assert/strict";
import { test } from "node:test";

import type { Turn } from "./inbox.ts";
import { type Reply, type Said, judgmentWords, lookProxy, ownFirst, ownWords, sourceTalk, unreadWhy } from "./proxy.ts";

const turn = (part: Partial<Turn> = {}): Turn => ({ kind: "proxy_review", ref: "wmh:task/A@1", rev: 3, title: "架空の作業", since: "2030-01-01T00:00:00.000Z", record: "R", ...part });
const talk = "0".repeat(25) + "1";
const source = `acz:thread/${talk}#turn=12`;

test("本人の記録は、上に並べて、そうと示す", () => {
  const [a, b, c] = [turn(), turn({ own_result: true }), turn({ by_author: true })];
  assert.deepEqual(ownFirst([a, b, c]), [b, c, a]);
  assert.equal(ownWords(a), null);
  assert.match(ownWords(b)!, /本人の記録/);
  assert.match(ownWords(c)!, /変更案を書いた本人/);
  assert.equal(judgmentWords("task accept"), "報告を受け入れた");
  assert.equal(judgmentWords("new thing"), "「new thing」の操作をした");
});

test("元の発言の参照", () => {
  assert.deepEqual(sourceTalk(source), { talk, turn: 12 });
  for (const other of [`acz:thread/${talk}`, `acz:thread/${talk}#turn=0`, "git:commit/abc"]) assert.equal(sourceTalk(other), null);
});

test("記録と元の発言を開く。位置は記録の返事のもの。元の発言を読めなければ、決めさせない", async () => {
  const replies: Record<string, Reply> = {
    "wmh:task/A@1 R": { state: "read", why: null, position: "記録の位置", record: { by: "wmh:actor/B", source, at: "x" } },
    "wmh:actor/B ": { state: "read", why: null, position: "担当の位置", item: { title: "実装担当" } },
  };
  const open = async (ref: string, record = "") => replies[`${ref} ${record}`];
  const words: Said = { state: "said", words: [{ text: "進めていいよ", question: null, at: "x" }], from: null };
  const found = await lookProxy(open, async () => words, turn());
  assert.equal(found.position, "記録の位置");
  assert.deepEqual([found.item?.rev, found.item?.proxy.name, found.item?.proxy.said], [3, "実装担当", words]);
  await assert.rejects(lookProxy(open, async () => Promise.reject(new Error("読めない")), turn()), /読めない/);
  // 発端が決まらなければ、尋ねない
  replies["wmh:task/A@1 R"].record = { by: "name:架空", source: null, at: "x" };
  const none = await lookProxy(open, async () => assert.fail(), turn());
  assert.deepEqual([none.item?.proxy.said, none.item?.proxy.name], [undefined, "架空"]);
  replies["wmh:task/A@1 R"].record = null;
  assert.equal((await lookProxy(open, async () => words, turn())).gone, true);
  replies["wmh:task/A@1 R"] = { state: "unavailable", why: "返事がない", position: null };
  assert.equal((await lookProxy(open, async () => words, turn())).failed, "返事がない");
});

test("何を記録したかを読めていなければ、わけを返す。知らない形も、読めていないとする", () => {
  const record = { by: null, source: null, at: "x" };
  assert.match(unreadWhy(record)!, /中身がない/);
  assert.equal(unreadWhy({ ...record, content: { kind: "unread", why: "伏せられている" } }), "伏せられている");
  assert.match(unreadWhy({ ...record, content: { kind: "new" } as never })!, /知らない形/);
  assert.equal(unreadWhy({ ...record, content: { kind: "decision", result: "accepted", proposal: "kbp:proposal/A" } }), null);
});
