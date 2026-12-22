import assert from "node:assert/strict";
import test from "node:test";
import { createBrowserNotify } from "./browserNotify.ts";
import type { ApprovalItem } from "./api.ts";

function item(item_id: string): ApprovalItem {
  return {
    item_id, thread_id: "t", kind: "question", state: "open",
    payload_json: { title: "確認" }, version: 1, created_at: 1,
  };
}

function setup() {
  const data = new Map<string, string>();
  const storage = {
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => { data.set(key, value); },
  };
  const events: string[] = [];
  const shown: Mock[] = [];
  class Mock {
    static permission: NotificationPermission = "granted";
    static answer: NotificationPermission = "granted";
    static async requestPermission() {
      events.push("request");
      return (Mock.permission = Mock.answer);
    }
    onclick?: () => void;
    title: string;
    options: NotificationOptions;
    constructor(title: string, options: NotificationOptions) {
      if (options.tag === "throw") throw new TypeError();
      this.title = title;
      this.options = options;
      shown.push(this);
    }
    close() { events.push("close:" + this.options.tag); }
  }
  const notify = createBrowserNotify(
    Mock as unknown as typeof Notification, () => storage, () => events.push("focus"),
  );
  function update(items: ApprovalItem[], hidden = true, loaded = true) {
    notify.update(items, [{ thread_id: "t", title: "作業" }], loaded, hidden, () => events.push("open"));
  }
  return { data, storage, events, shown, Mock, notify, update };
}

test("初回取得を待ち、既存分と再登場した ID は通知しない", async () => {
  const { notify, update, shown } = setup();
  await notify.change(true);
  update([], true, false);
  update([item("old")]);
  update([item("old"), item("new")]);
  update([]);
  update([item("new"), item("old")]);
  assert.equal(shown.length, 1);
  assert.equal(shown[0].title, "承認待ち（問い）");
  assert.deepEqual(shown[0].options, { tag: "new", body: "作業 — 確認" });
});

test("前面、OFF、未許可の間に届いた分は後からも通知しない", async () => {
  const { notify, update, Mock, shown } = setup();
  update([]);
  update([item("off")]);
  await notify.change(true);
  update([item("front")], false);
  Mock.permission = "default";
  update([item("default")]);
  Mock.permission = "denied";
  update([item("denied")]);
  Mock.permission = "granted";
  update(["off", "front", "default", "denied"].map(item));
  assert.equal(shown.length, 0);
});

test("未回答だけを通知し、解決や終了時に一度だけ閉じる", async () => {
  const { notify, update, events, shown } = setup();
  await notify.change(true);
  update([]);
  update([item("a"), item("b"), { ...item("c"), state: "cancelled" }]);
  update([{ ...item("a"), state: "answered" }, item("b")]);
  assert.deepEqual(events, ["close:a"]);
  update([]);
  assert.deepEqual(events, ["close:a", "close:b"]);
  update([item("d")]);
  notify.closeAll();
  assert.equal(shown.length, 3);
  assert.deepEqual(events, ["close:a", "close:b", "close:d"]);
});

test("ツールの許可は不明な題を補わず、本文を切り詰め、クリックで移動して閉じる", async () => {
  const { notify, update, events, shown } = setup();
  await notify.change(true);
  update([]);
  update([{ ...item("a"), kind: "tool_permission", thread_id: "other",
    payload_json: { title: "あ".repeat(150) } }]);
  assert.equal(shown[0].title, "承認待ち（ツールの許可）");
  assert.equal(shown[0].options.body, "あ".repeat(119) + "…");
  shown[0].onclick!();
  update([]);
  assert.deepEqual(events, ["focus", "open", "close:a"]);
});

test("通知の生成に失敗しても次を処理し、非対応でも落ちない", async () => {
  const { notify, update, storage, shown } = setup();
  await notify.change(true);
  update([]);
  update([item("throw"), item("ok")]);
  assert.equal(shown.length, 1);
  const missing = createBrowserNotify(null, () => storage);
  missing.update([], [], true, true, () => {});
  missing.update([item("a")], [], true, true, () => {});
  assert.equal(await missing.change(true), false);
});

test("既定は OFF で許可を得た場合だけ ON を保存する", async () => {
  const { notify, Mock, data, events } = setup();
  assert.equal(notify.enabled(), false);
  Mock.permission = "default";
  Mock.answer = "denied";
  assert.equal(await notify.change(true), false);
  assert.equal(data.size, 0);
  Mock.permission = "default";
  Mock.answer = "granted";
  assert.equal(await notify.change(true), true);
  assert.equal(data.get("acz.browser-notify"), "on");
  await notify.change(false);
  assert.equal(data.get("acz.browser-notify"), "off");
  assert.deepEqual(events, ["request", "request"]);
});

test("保存先の取得、読み書きに失敗したときは OFF", async () => {
  const { notify, storage } = setup();
  const fail = () => { throw new Error(); };
  assert.equal(createBrowserNotify(null, fail).enabled(), false);
  await notify.change(true);
  storage.getItem = fail;
  assert.equal(notify.enabled(), false);
  storage.getItem = () => "on";
  storage.setItem = fail;
  assert.equal(await notify.change(false), false);
  assert.equal(notify.enabled(), false);
});
