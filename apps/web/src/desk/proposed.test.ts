import assert from "node:assert/strict";
import { test } from "node:test";

import { fieldName, loosened, sideNames, texts } from "./proposed.ts";

const open = { all: "allow", except: {} };
const closed = { all: "deny", except: {} };

test("公開範囲は、印と同じ言葉で出す。限りがない側も、空にしない", () => {
  assert.equal(fieldName("ai"), "AIに送る範囲");
  assert.deepEqual(texts("ai", open), ["どのAIにも送ってよい"]);
  assert.deepEqual(texts("ai", { all: "allow", except: { codex: "deny" } }), ["codex に送らない"]);
  assert.deepEqual(texts("ai", closed), ["どのAIにも送らない"]);
  assert.deepEqual(["none", "limited", "public"].flatMap((one) => texts("external", one)), ["外に公開しない", "公開は限られる", "外に公開してよい"]);
});

test("緩める変更を示す", () => {
  const ai = (before: object, after: object) => loosened([{ field: "ai", before, after }]);
  const codex = { all: "allow", except: { codex: "deny" } };
  assert.deepEqual(ai(codex, open), ["送れる相手が増える：codex"]);
  assert.deepEqual(ai(open, codex), []);
  assert.deepEqual(ai(closed, open), ["送れる相手が増える：すべてのAI"]);
  assert.deepEqual(ai(closed, { all: "deny", except: { claude: "allow" } }), ["送れる相手が増える：claude"]);
  assert.deepEqual(ai({ all: "deny", except: { claude: "allow" } }, codex), ["送れる相手が増える：ほかのAI"]);
  // 一方を緩め、一方を閉じる
  assert.deepEqual(ai(codex, { all: "allow", except: { claude: "deny" } }), ["送れる相手が増える：codex"]);
  const external = (before: string, after: string) => loosened([{ field: "external", before, after }]);
  assert.deepEqual(external("none", "limited"), ["公開が広がる（外に公開しない → 公開は限られる）"]);
  assert.deepEqual(external("public", "none"), []);
  assert.deepEqual(external("limited", "limited"), []);
});

test("ほかの項目は、日本語の言葉で出す。知らないものは、そのまま", () => {
  assert.deepEqual(texts("kind", "method"), ["方法"]);
  assert.deepEqual(texts("support", "confirmed"), ["確認済み"]);
  assert.deepEqual(texts("impact", "high"), ["大"]);
  assert.deepEqual(texts("state", "retired"), ["廃止"]);
  assert.deepEqual(texts("works", ["build", "improve"]), ["実装、改良"]);
  assert.deepEqual(texts("topics", ["撮影日", "EXIF"]), ["撮影日、EXIF"]);
  assert.deepEqual(texts("exceptions", ["一つ目", "二つ目"]), ["一つ目", "二つ目"]);
  for (const empty of [null, "", []]) assert.deepEqual(texts("basis", empty), ["（なし）"]);
  assert.deepEqual(texts("words", [{ topic: "撮影日", add: ["撮った日"] }, { work: "build", remove: ["作る"] }]), ["撮影日（撮った日）", "実装（作る）"]);
  assert.deepEqual(texts("evidence", [{ id: "E", ref: "kbp:entry/A", role: "origin", depth: "checked" }]), ["由来：kbp:entry/A（原文と照合）"]);
  assert.deepEqual(texts("evidence", [{ id: "E", ref: null, role: null, reason: null }]), ["（示せない）"]);
  assert.deepEqual(texts("relations", [{ kind: "premise", ref: "kbp:knowledge/A@1" }, null]), ["前提：kbp:knowledge/A@1", "（示せない）"]);
  assert.deepEqual(texts("examples", [{ kind: "hide", text: "文言を直す" }]), ["出るべきでない作業：文言を直す"]);
  assert.deepEqual(sideNames("evidence"), ["取り消すもの", "足すもの"]);
  assert.deepEqual(sideNames("body"), ["前", "後"]);
  assert.equal(fieldName("new_thing"), "new_thing");
  assert.deepEqual(texts("new_thing", { a: 1 }), [{ a: 1 }]);
  assert.deepEqual(texts("new_thing", [{ a: 1 }]), [{ a: 1 }]);
});
