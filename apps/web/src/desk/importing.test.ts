import assert from "node:assert/strict";
import { test } from "node:test";

import { type Known, type Looked, type Row, judge, policyLoosens, readList } from "./importing.ts";

const file = (rows: unknown, more: object = {}) => JSON.stringify({ repositories: rows, ...more });
const row = (line: number, to: Partial<Row> = {}): Row => ({ line, path: `C:/work/${line}`, ...to });
const known = (to: Partial<Known> = {}): Known => ({ id: "R1", audience: null, push_policy: null, push_refs: null, frozen_at: null, ...to });
const looked = (repositories: Known[] = [], to: Partial<Looked> = {}): Looked => ({ path: "C:/work/a", name: "a", git: true, roots: [], workspace: null, repositories, ...to });

test("ACZ-25 知らない項目か値があれば、どの行かを言って、何も読み込まない", () => {
  for (const [text, say] of [
    ["{", /JSON/],
    [JSON.stringify([]), /形ではない/],
    [file([{ path: "a" }], { version: 1 }), /version/],
    [file([{ path: "a" }, { path: "b", audiance: "private" }]), /2件目.*audiance/],
    [file([{ path: "a", audience: "secret" }]), /1件目.*audience.*secret/],
    [file([{ path: "a", push_policy: "allow" }]), /push_policy/],
    [file([{ path: "a", push_refs: "refs/heads/main" }]), /push_refs/],
    [file([{ name: "a" }]), /path/],
    [file([]), /1件もない/],
    [file([null]), /1件目/],
  ] as const) {
    const read = readList(text);
    assert.equal(typeof read, "string", text);
    assert.match(read as string, say, text);
  }
  assert.deepEqual(readList(file([{ path: "C:/work/a", audience: "private" }, { path: "b", name: "B" }])), [
    { line: 1, path: "C:/work/a", audience: "private" }, { line: 2, path: "b", name: "B" },
  ]);
});

test("ACZ-25 もう登録してあるリポジトリを緩める行は、何が緩むかを言う", () => {
  const now = known({ audience: "public", push_policy: "deny" });
  const [loose] = judge([row(1, { audience: "private", push_policy: "confirm" })], [looked([now])]);
  assert.equal(loose.error, undefined);
  assert.equal(loose.loosens.length, 2, loose.loosens.join());
  const [tight] = judge([row(1, { audience: "public", push_policy: "deny" })], [looked([known({ audience: "private", push_policy: "confirm" })])]);
  assert.deepEqual([tight.loosens, tight.changes], [[], true]);
  const [same] = judge([row(1, { audience: "public" })], [looked([now])]);
  assert.equal(same.changes, false);
  // 当たるリポジトリが二つなら、どちらかを緩めれば、緩める
  const [two] = judge([row(1, { push_policy: "confirm" })], [looked([known(), known({ id: "R2", push_policy: "deny" })])]);
  assert.equal(two.loosens.length, 1);
  const [fresh] = judge([row(1, { audience: "private" })], [looked()]);
  assert.deepEqual([fresh.loosens, fresh.changes], [[], true]);
});

test("ACZ-25 決めたブランチを足すのは、緩める", () => {
  const listed = known({ push_policy: "listed", push_refs: ["refs/heads/main"] });
  assert.equal(policyLoosens(listed, "listed", ["refs/heads/main"]), false);
  assert.equal(policyLoosens(listed, "listed", ["refs/heads/main", "refs/tags/v1"]), true);
  assert.equal(policyLoosens(listed, "deny"), false);
  assert.equal(policyLoosens(listed, "confirm"), true);
  assert.equal(policyLoosens(known(), "confirm"), false);
  assert.equal(policyLoosens(known(), "listed", ["refs/heads/main"]), false);
});

test("ACZ-25 保存できない行は、わけを言い、ほかの行は進められる", () => {
  const rows = [
    row(1, { push_policy: "listed" }),
    row(2, { push_refs: ["refs/heads/main"] }),
    row(3, { push_policy: "listed", push_refs: ["main"] }),
    row(4, { audience: "local", push_policy: "confirm" }),
    row(5, { push_policy: "confirm" }),
    row(6, { audience: "public" }),
    row(7),
    row(8, { audience: "local" }),
  ];
  const found = [looked(), looked(), looked(), looked(), looked([known({ audience: "local", push_policy: "deny" })]), looked([], { git: false }), "そのフォルダがないか、開けない", looked()];
  const judged = judge(rows, found);
  assert.deepEqual(judged.map((one) => one.error !== undefined), [true, true, true, true, true, true, true, false], judged.map((one) => one.error).join("\n"));
  assert.equal(judged[6].error, "そのフォルダがないか、開けない");
});

test("ACZ-25 同じリポジトリの行が違う値なら、どちらも保存しない", () => {
  const rows = [row(1, { audience: "public" }), row(2, { audience: "private" }), row(3), row(4, { audience: "public" })];
  const found = [looked([], { roots: ["c1"] }), looked([], { roots: ["c1"] }), looked([], { roots: ["c1"] }), looked([], { roots: ["c2"] })];
  const judged = judge(rows, found);
  assert.match(judged[0].error!, /2件目/);
  assert.match(judged[1].error!, /1件目/);
  assert.deepEqual([judged[2].error, judged[3].error], [undefined, undefined]);
  const [a, b] = judge([row(1, { audience: "public" }), row(2, { audience: "public" })], [looked([known()]), looked([known()])]);
  assert.deepEqual([a.error, b.error], [undefined, undefined]);
});
