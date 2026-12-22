import assert from "node:assert/strict";
import test from "node:test";
import { createDrafts } from "./drafts.ts";

function memory() {
  const items = new Map<string, string>();
  return {
    get length() { return items.size; },
    key: (index: number) => [...items.keys()][index] ?? null,
    getItem: (key: string) => items.get(key) ?? null,
    setItem: (key: string, value: string) => { items.set(key, value); },
    removeItem: (key: string) => { items.delete(key); },
  };
}

test("再読み込み後も空白と改行を含めてスレッドごとに復元し、空文字だけ削除する", () => {
  const store = memory();
  const drafts = createDrafts(() => store);
  drafts.write("a", "  本文\n続き\n");
  drafts.write("b", " ");
  const restored = createDrafts(() => store);
  assert.equal(restored.read("a"), "  本文\n続き\n");
  restored.write("a", "");
  assert.equal(store.length, 1);
  assert.equal(restored.read("a"), "");
  assert.equal(restored.read("b"), " ");
});

test("送信成功時は送った下書きだけ消し、送信中の編集を守る", () => {
  const store = memory();
  const drafts = createDrafts(() => store);
  drafts.write("a", " 本文 ");
  drafts.write("b", "別");
  drafts.sent("a", " 本文 ");
  assert.equal(store.length, 1);
  assert.equal(drafts.read("b"), "別");
  drafts.write("a", "次");
  drafts.sent("a", " 本文 ");
  assert.equal(drafts.read("a"), "次");
});

test("巻き戻した発言を保存し、書きかけは上書きしない", () => {
  const store = memory();
  const drafts = createDrafts(() => store);
  drafts.rewind("a", "戻す");
  drafts.rewind("a", "別");
  assert.equal(createDrafts(() => store).read("a"), "戻す");
});

test("ストレージの取得拒否や容量超過でも入力と削除ができる", () => {
  const fail = () => { throw new Error("保存不可"); };
  const store = { ...memory(), setItem: fail };
  for (const drafts of [createDrafts(fail), createDrafts(() => store)]) {
    assert.equal(drafts.read("a"), "");
    drafts.write("a", "本文");
    assert.equal(drafts.read("a"), "本文");
    drafts.sent("a", "本文");
    assert.equal(drafts.read("a"), "");
  }
});

test("更新の新しい200件を残し、他の設定は消さない", () => {
  const store = memory();
  store.setItem("other", "設定");
  let time = 0;
  const drafts = createDrafts(() => store, () => ++time);
  for (let i = 0; i < 200; i++) drafts.write(String(i), "本文");
  drafts.write("0", "更新");
  drafts.write("200", "追加");
  assert.equal(store.length, 201);
  assert.equal(store.getItem("other"), "設定");
  assert.equal(drafts.read("0"), "更新");
  assert.equal(drafts.read("1"), "");
  assert.equal(drafts.read("200"), "追加");
});
