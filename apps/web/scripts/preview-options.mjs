import assert from "node:assert/strict";

const screens = new Map([
  ["thread", ["thread/sample", ".composer textarea"]],
  ["approvals", ["approvals", ".approval-mode-card select"]],
  ["notifications", ["notifications", ".notifications"]],
]);

export function parsePreview(args) {
  const [screen, ...rest] = args;
  assert(screens.has(screen), "画面を指定してください: " + [...screens.keys()].join(", "));
  const [route, ready] = screens.get(screen);
  const widths = [];
  const steps = [];
  const names = new Set();
  const take = () => {
    const value = rest.shift();
    assert(value !== undefined && !value.startsWith("--"), "引数が足りません");
    return value;
  };
  while (rest.length) {
    const action = rest.shift();
    switch (action) {
      case "--width": {
        const width = Number(take());
        assert(Number.isInteger(width) && width >= 320 && width <= 2560, "幅は 320〜2560 の整数です");
        if (!widths.includes(width)) widths.push(width);
        break;
      }
      case "--shot": {
        const name = take();
        assert(/^[a-z0-9_-]{1,64}$/.test(name) && !names.has(name), "不正または重複した画像名です");
        names.add(name);
        steps.push({ action, name });
        break;
      }
      case "--fill":
        steps.push({ action, selector: take(), value: take() });
        break;
      case "--click":
      case "--wait":
        steps.push({ action, selector: take() });
        break;
      default:
        throw new Error("不明な操作です: " + action);
    }
  }
  if (!widths.length) widths.push(360, 390, 768, 1280);
  if (!names.size) steps.push({ action: "--shot", name: screen });
  return { route, ready, widths, steps };
}

export function mockResponse(url, method, assets, responses) {
  const { origin, pathname } = new URL(url);
  if (origin !== "http://127.0.0.1" || method !== "GET") return null;
  if (assets.has(pathname)) return { path: assets.get(pathname) };
  if (responses.has(pathname)) return { json: responses.get(pathname) };
  return { status: 404 };
}
