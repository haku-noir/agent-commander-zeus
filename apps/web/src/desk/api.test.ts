import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";

import { Refused, Silent, browserName, change, hasKey, newOperation, remember, settle, takeCode } from "./api.ts";

const kept = new Map<string, string>();
const asked: { path: string; headers: Record<string, string>; body: Record<string, unknown> }[] = [];
let answers: (Response | null)[] = [];
const put = (name: string, value: unknown) => Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });

const told = (status: number, body: object) => new Response(JSON.stringify(body), { status });

beforeEach(() => {
  kept.clear();
  asked.length = 0;
  put("localStorage", {
    getItem: (name: string) => kept.get(name) ?? null,
    setItem: (name: string, value: string) => kept.set(name, value),
    removeItem: (name: string) => kept.delete(name),
  });
  put("fetch", async (path: string, { headers, body }: { headers: Record<string, string>; body: string }) => {
    asked.push({ path, headers, body: JSON.parse(body ?? "{}") });
    const answer = answers.shift();
    if (!answer) throw new TypeError("つながらない");
    return answer;
  });
});

test("操作IDは、時刻の順に並ぶ26文字になる", () => {
  assert.equal(newOperation(0, new Uint8Array(10)), "0".repeat(26));
  assert.equal(newOperation(2 ** 48 - 1, new Uint8Array(10).fill(255)), `7${"Z".repeat(25)}`);
  assert.ok(newOperation(1) < newOperation(2));
});

test("答えを聞けなければ、同じ操作IDで送り直す。答えを聞いたら、次は別のものにする", async () => {
  const say = () => change("POST", "/in", { text: "続けて" }, [0, 0]);
  answers = [null, told(503, { message: "始め直し" }), null];
  await assert.rejects(say(), Silent);
  answers = [told(200, { again: true }), told(200, { again: false }), told(409, { error: "blocked", message: "だめ" }), told(200, {})];
  assert.deepEqual(await say(), { again: true });
  assert.equal(new Set(asked.map((one) => one.body.operation)).size, 1);
  await say();
  await assert.rejects(say(), (error: Refused) => error.code === "blocked" && error.message === "だめ");
  await say();
  assert.equal(new Set(asked.map((one) => one.body.operation)).size, 4);
  answers = [null, told(200, {})];
  await settle("/answer", { allow: true }, [0]);
  assert.deepEqual(asked.at(-1)?.body, { allow: true });
});

test("リンクの符号は、読んだらすぐ消える。鍵は見出しにだけ付き、使えなくなれば捨てる", async () => {
  const code = "ab12".repeat(16);
  const shown: string[] = [];
  put("location", { hash: `#open=${code}`, pathname: "/" });
  put("history", { replaceState: (_: unknown, __: string, to: string) => shown.push(to) });
  assert.equal(takeCode(), code);
  assert.deepEqual(shown, ["/"]);
  answers = [told(200, { id: "x", key: "secret" }), told(200, {}), told(401, { error: "unauthorized", message: "鍵がない" })];
  await remember(code);
  await settle("/one", {});
  assert.equal(asked[1].headers.Authorization, "Bearer secret");
  assert.ok(!JSON.stringify([asked[1].path, asked[1].body]).includes("secret"));
  await assert.rejects(settle("/two", {}), Refused);
  assert.equal(hasKey(), false);
  assert.equal(browserName("Mozilla/5.0 (Windows NT 10.0) Chrome/1 Safari/1 Edg/1"), "Edge（Windows）");
});
