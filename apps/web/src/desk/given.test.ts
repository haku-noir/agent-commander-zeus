import assert from "node:assert/strict";
import { test } from "node:test";

import { outsideRef, refName, sectionName, size, sorted } from "./given.ts";
import type { Given } from "./types.ts";

const HERE = "01AAAAAAAAAAAAAAAAAAAAAAAA";
const THERE = "01BBBBBBBBBBBBBBBBBBBBBBBB";
const titleOf = () => "設計の相談";
const item = (part: Partial<Given>): Given =>
  ({ how: "given", section: null, ref: null, title: null, range: null, bytes: null, count: 1, reason: null, text: null, ...part });

test("内部の記号は、言葉にする", () => {
  assert.equal(sectionName("rules:role"), "守ること（役割）");
  assert.equal(sectionName("something"), "そのほか");
  assert.equal(sectionName("place"), "送らない場所");
  assert.equal(refName(`acz:thread/${HERE}#turn=3-7`, HERE, titleOf), "3〜7番");
  assert.equal(refName(`acz:thread/${THERE}#turn=4-4`, HERE, titleOf), "「設計の相談」の4番");
  assert.equal(refName(`acz:thread/${HERE}#turn=2`, HERE, titleOf), "2番");
  assert.equal(refName("wmh:task/1", HERE, titleOf), "wmh:task/1");
});

test("渡したもの、省いたもの、開いたものに分ける", () => {
  const { given, omitted, opened } = sorted([
    item({ section: "acz", text: "添えた", bytes: 9 }),
    item({ section: "note", ref: `acz:thread/${HERE}#turn=7`, range: "v4", bytes: 1200 }),
    item({ section: "rules:shared", range: "v2@acz:workspace/x", reason: "changed" }),
    item({ how: "omitted", section: "talk", ref: `acz:thread/${HERE}#turn=1-4`, reason: "limit", count: 4 }),
    item({ how: "opened", section: "letter", ref: `acz:thread/${THERE}#turn=2` }),
  ], HERE, titleOf);
  assert.deepEqual(given.map((one) => [one.section, one.what, one.why]), [
    ["添えた文", "", ""], ["現在地", "第4版", ""], ["守ること（全体の指示）", "第2版", "変わったので添えた"],
  ]);
  assert.deepEqual([omitted[0].what, omitted[0].why, omitted[0].count], ["1〜4番", "量の上限", 4]);
  assert.equal(opened[0].what, "「設計の相談」の2番");
});

test("分からない量を、0にしない", () => {
  assert.equal(size(null), "取得できない");
  assert.equal(size(0), "0 B");
  assert.equal(size(2150), "2.1 KB");
});

test("WMHとKBPの参照は、中身を開ける。節の指定は除く。これから作るものと、ほかの参照は開けない", () => {
  const id = "0123456789ABCDEFGHJKMNPQRS";
  assert.equal(outsideRef(`wmh:task/${id}`), `wmh:task/${id}`);
  assert.equal(outsideRef(`kbp:knowledge/${id}@2#sec=a`), `kbp:knowledge/${id}@2`);
  assert.equal(outsideRef(`架空の設計（wmh:doc/${id}）を見る`), `wmh:doc/${id}`);
  assert.equal(outsideRef(`wmh:task/${id}X`), null);
  for (const other of ["wmh:task", "acz:thread/x#turn=1", "git:r@c:a", "架空の参照", null]) assert.equal(outsideRef(other), null);
});
