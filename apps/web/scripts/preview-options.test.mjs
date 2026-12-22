import assert from "node:assert/strict";
import test from "node:test";
import { parsePreview, mockResponse } from "./preview-options.mjs";

test("入力、撮影、クリック、待機の順を保ち、幅を選べる", () => {
  const p = parsePreview(["approvals", "--width", "375", "--fill", "input", "10",
    "--shot", "before", "--click", "button", "--wait", ".page", "--width", "800"]);
  assert.deepEqual(p.widths, [375, 800]);
  assert.deepEqual(p.steps, [
    { action: "--fill", selector: "input", value: "10" },
    { action: "--shot", name: "before" }, { action: "--click", selector: "button" },
    { action: "--wait", selector: ".page" },
  ]);
  for (const screen of ["thread", "approvals", "notifications"]) {
    assert.deepEqual(parsePreview([screen]).steps, [{ action: "--shot", name: screen }]);
  }
});

test("外部 URL、出力先の逸脱、上書き、不明な操作を拒否する", () => {
  for (const args of [["https://example.invalid"], ["thread", "--shot", "../escape"],
    ["thread", "--shot", "a", "--shot", "a"], ["notifications", "--fill", "input"], ["board"],
    ["thread", "--width", "319"], ["thread", "--eval", "1"]]) {
    assert.throws(() => parsePreview(args));
  }
});

test("同じ起点の GET のみ人工データかビルド済み資源で応答する", () => {
  const serve = (url, method = "GET") => mockResponse(url, method,
    new Map([["/", "index.html"]]), new Map([["/api/threads", { threads: [] }]]));
  const origin = "http://127.0.0.1";
  assert.deepEqual(serve(origin), { path: "index.html" });
  assert.deepEqual(serve(origin + "/api/threads?a=b"), { json: { threads: [] } });
  assert.deepEqual(serve(origin + "/unknown"), { status: 404 });
  assert.equal(serve("https://example.invalid"), null);
  assert.equal(serve(origin + ":4444"), null);
  assert.equal(serve(origin + "/api/threads", "POST"), null);
});
