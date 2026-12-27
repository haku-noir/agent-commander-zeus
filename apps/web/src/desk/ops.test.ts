import assert from "node:assert/strict";
import { test } from "node:test";

import { deniedFor, leftWords, ranges, staying, tighten, withDenied } from "./ops.ts";
import type { Input, Turn } from "./types.ts";

test("番号は、続くものをまとめる", () => {
  assert.equal(ranges([7, 5, 6, 3]), "3番、5〜7番");
  assert.equal(ranges([4]), "4番");
});

test("送らない先は、名前があればその値、なければ一括の値", () => {
  assert.equal(deniedFor({ all: "allow", except: { codex: "deny" } }, "codex"), true);
  assert.equal(deniedFor({ all: "allow", except: { codex: "deny" } }, "claude"), false);
  assert.equal(deniedFor({ all: "deny", except: { claude: "allow" } }, "claude"), false);
  assert.equal(deniedFor({ all: "deny" }, "agy"), true);
});

test("分岐で写さないものは、ある分だけを数で出し、担当の番号は出さない", () => {
  const none = { waiting: 0, to_answer: 0, awaiting: 0, approvals: 0, clearances: 0, grants: 0, awaited: 0 };
  assert.deepEqual(leftWords(none, null), []);
  const some = { ...none, waiting: 2, grants: 1, actor: "wmh:actor/0000000000000000000000000K" };
  assert.deepEqual(leftWords(some, "実装担当-1"), ["待っている入力のある応答 2件", "この会話だけのpushの許し 1件", "担当（実装担当-1）"]);
  assert.deepEqual(leftWords(some, null).at(-1), "担当（名前は取得できない）");
});

test("前の会話に残るのは、まだ送っていない利用者の入力で、問いへの答えは入らない", () => {
  const input = (id: string, kind: string, more: Partial<Input> = {}) => ({ id, kind, body: id, from_thread: null, steer: null, withdrawn: false, at: "", ...more });
  const turn = (state: string, inputs: Input[]) => ({ state, inputs }) as Turn;
  const turns = [
    turn("completed", [input("済んだ", "user")]),
    turn("waiting", [input("残る", "user"), input("依頼", "request"), input("取り下げた", "user", { withdrawn: true }), input("答え", "user", { answers_ask: true })]),
  ];
  assert.deepEqual(staying(turns).map((one) => one.id), ["残る"]);
});

test("続きの会話が緩いときだけ、両方を満たす値を作る", () => {
  const open = { all: "allow" } as const;
  const noCodex = { all: "allow", except: { codex: "deny" } } as const;
  assert.equal(tighten(open, open), null);
  assert.equal(tighten(noCodex, open), null);
  assert.equal(tighten(noCodex, noCodex), null);
  assert.deepEqual(tighten(open, noCodex), noCodex);
  assert.deepEqual(tighten(noCodex, { all: "allow", except: { agy: "deny" } }), { all: "allow", except: { codex: "deny", agy: "deny" } });
  // 一括で送らないと決めた値は、名前を挙げた先だけに送れる
  const onlyClaude = { all: "deny", except: { claude: "allow" } } as const;
  assert.deepEqual(tighten(open, onlyClaude), onlyClaude);
  assert.deepEqual(tighten(noCodex, onlyClaude), { all: "deny", except: { claude: "allow" } });
});

test("印を変えても、一括の値は変えず、例外だけを変える", () => {
  const providers = ["claude", "codex", "agy"];
  assert.deepEqual(withDenied({ all: "allow" }, providers, ["codex"]), { all: "allow", except: { codex: "deny" } });
  assert.deepEqual(withDenied({ all: "allow", except: { codex: "deny" } }, providers, []), { all: "allow" });
  // 一覧にないプロバイダの例外と、一括の値は、そのまま
  assert.deepEqual(withDenied({ all: "deny", except: { other: "allow" } }, providers, ["codex", "agy"]),
    { all: "deny", except: { other: "allow", claude: "allow" } });
});
