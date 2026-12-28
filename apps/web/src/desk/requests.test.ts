import assert from "node:assert/strict";
import { test } from "node:test";

import { actorWords, type Letter, seats, stageWords, waiter } from "./requests.ts";
import type { Talk } from "./types.ts";

const talk = (id: string, more: Partial<Talk> = {}) => ({ id, holds: [], archived_at: null, ...more }) as unknown as Talk;
const letter = (sender: string, receiver: string, more: Partial<Letter> = {}): Letter => ({
  id: `${sender}${receiver}`, kind: "request", sender, receiver, holder: receiver, task_ref: null, task_version: null,
  body: "", created_at: "", accepted_at: null, reminded_at: null, silent_at: null, ...more,
});
const name = (thread: string) => thread;

test("番を持たない側が待つ。質問が返れば、送った側の番になる", () => {
  assert.equal(waiter(letter("a", "b")), "a");
  const asked = letter("a", "b", { holder: "a" });
  assert.equal(waiter(asked), "b");
  assert.equal(stageWords(asked, name), "a の番、質問が返っている");
  assert.equal(stageWords(letter("a", "b", { accepted_at: "x", reminded_at: "x" }), name), "b の番、引き受けた、催促した");
  assert.equal(stageWords(letter("a", "b", { reminded_at: "x", silent_at: "x" }), name), "b の番、返信がない");
});

test("担当の欄は、取得できないことを「担当なし」にしない", () => {
  assert.equal(actorWords(talk("a"), false), null);
  assert.equal(actorWords(talk("a"), true), "担当の名前を取得できない");
  assert.equal(actorWords(talk("a", { actor: null }), true), "担当なし");
  assert.equal(actorWords(talk("a", { actor: { ref: "r", name: null } }), true), "担当の名前は取得できない");
  assert.equal(actorWords(talk("a", { actor: { ref: "r", name: "n" } }), true), "担当：n");
});

test("依頼、担当、止めている理由のある会話だけを並べ、待っている相手を一度ずつ出す", () => {
  const talks = [talk("a"), talk("b"), talk("c"), talk("d", { holds: [{ reason: "stopped", peer: null, until: null }] }), talk("e", { archived_at: "x", actor: { ref: "r", name: "n" } })];
  const letters = [letter("a", "b"), letter("a", "b", { id: "2" }), letter("b", "a", { holder: "b", id: "3" })];
  const found = seats(talks, letters);
  assert.deepEqual(found.map((one) => one.talk.id), ["a", "b", "d"]);
  assert.deepEqual([found[0]!.waitingFor, found[0]!.sent.length, found[0]!.received.length], [["b"], 2, 1]);
  assert.deepEqual(found[1]!.waitingFor, []);
});
