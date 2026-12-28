import assert from "node:assert/strict";
import { test } from "node:test";

// ブラウザの部品の代わり。読む順だけを見る
const asked: string[] = [];
let answerState = () => {};
const kept = new Map([["acz.key", "鍵"]]);
let line: { onmessage?: (said: { data: string }) => void } | null = null;
class Line {
  static OPEN = 1;
  readyState = 1;
  onmessage?: (said: { data: string }) => void;
  constructor() { line = this; }
  send() {}
  close() {}
}
const answers: Record<string, unknown> = {
  setup: { ready: true }, tickets: { ticket: "札" }, state: { generation: "a", erased: { words: 0, places: 0 } },
};
Object.assign(globalThis, {
  localStorage: { getItem: (name: string) => kept.get(name) ?? null, setItem: (name: string, value: string) => kept.set(name, value), removeItem: (name: string) => kept.delete(name) },
  location: { hash: "", origin: "http://127.0.0.1:1" },
  addEventListener: () => {},
  document: { addEventListener: () => {}, hidden: false },
  setInterval: () => 0,
  WebSocket: Line,
  fetch: async (path: string) => {
    const name = path.replace("/api/v1/", "").split("?")[0];
    asked.push(name);
    if (name === "state") await new Promise<void>((done) => (answerState = done));
    // 中身は答えない。頼まれたことだけを見る
    if (!(name in answers)) await new Promise(() => {});
    return { ok: true, json: async () => answers[name] };
  },
});

test("消した回数を読み終えてから、中身を読む", async () => {
  // 逆だと、消す前に読んだ中身を、消した後のものと取り違えて、残してしまう
  const { start } = await import("./live.ts");
  await start();
  line?.onmessage?.({ data: '{"kind":"hello"}' });
  const turn = () => new Promise((done) => setImmediate(done));
  await turn();
  assert.deepEqual(asked, ["setup", "tickets", "state"]);
  answerState();
  for (let n = 0; n < 100 && !asked.includes("threads"); n++) await turn();
  assert.ok(asked.includes("threads"), asked.join());
});
