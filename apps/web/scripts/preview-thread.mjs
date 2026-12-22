// ビルド済みの画面を人工のデータで操作する。HTTP と WebSocket はすべてブラウザ内で受ける。
import assert from "node:assert/strict";
import { mkdtemp, readdir } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";

import { parsePreview, mockResponse } from "./preview-options.mjs";

const args = process.argv.slice(2);
const checkThread = args[0] === "--check-thread";
// npm run build の後に node scripts/preview-thread.mjs --check-width で確認する。
const checkWidth = args[0] === "--check-width";
const checkPolicy = args[0] === "--check-rate-limit";
const preview = parsePreview(checkPolicy ? ["thread", "--width", "390", "--shot", "overview"] :
  checkWidth ? ["thread", "--width", "390", "--width", "1280"] :
  checkThread ? [
  "thread", ...args.slice(1).flatMap(w => ["--width", w]),
  "--fill", ".composer textarea", "入力中のメッセージ", "--shot", "thread",
  "--click", ".composer-bar .pill", "--wait", ".composer-pop", "--shot", "model",
] : args);
const dist = fileURLToPath(new URL("../dist/", import.meta.url));
const assets = new Map([["/", join(dist, "index.html")]]);
for (const file of await readdir(join(dist, "assets"))) {
  assets.set("/assets/" + file, join(dist, "assets", file));
}
const origin = "http://127.0.0.1";
const thread = {
  thread_id: "sample", project_id: "demo", title: "入力欄の確認", cwd: "demo",
  role: "free", parent_thread_id: null, status: "active",
  activity: "idle", queued: 0, open_approvals: 0, provider: "codex", run_status: null,
  rate_limited: false, fallback_pending: false, model: "long-model-name-for-layout-check",
  effort: "high", usage: { thread: null },
};
if (checkPolicy) {
  Object.assign(thread, {
    rate_limited: true, fallback_pending: true, rate_limit_action: "auto_resume",
    auto_resume_weekly_limit_percent: 85, resume_scheduled_at: Date.now() + 86_400_000,
  });
}
const responses = new Map(Object.entries({
  "/api/health": { status: "ok", version: "demo", caller: { via: "local" },
    providers: ["codex", "claude"], default_provider: "codex", profiles: [] },
  "/api/projects": { projects: [{ project_id: "demo", name: "デモ", root_path: "demo" }] },
  "/api/threads": { threads: [thread] },
  "/api/threads/sample/events": { events: [], limit: 500 },
  "/api/approvals": { approvals: [] },
  "/api/quota": { providers: [] },
  "/api/workspace/conflicts": { conflicts: [] },
  "/api/approval-mode": { mode: "default" },
  "/api/notifications": { notifications: [], unread_count: 0 },
  "/api/templates": { templates: [], sets: [] },
}));

if (checkWidth) {
  const edges = Array.from({ length: 10 }, (_, i) => "N" + i + " --> N" + (i + 1));
  const diagram = ["```mermaid", "flowchart LR", ...edges, "```"].join("\n");
  const table = ["項目", "---", "値"].map(cell => "|" + (cell + "|").repeat(54)).join("\n");
  const code = ["```text", "0123456789".repeat(24), "```"].join("\n");
  const events = [
    ["assistant_message", { text: [diagram, table, code].join("\n\n") }],
    ["tool_call", { name: "sample", input: { value: "確認" } }],
    ["tool_result", { output: "確認結果".repeat(50) }],
    ["assistant_message", { text: "普通のメッセージです。".repeat(12) }],
  ].map(([kind, payload_json], i) => ({
    thread_id: "sample", seq: i + 1, created_at: 1000, kind, payload_json,
  }));
  responses.set("/api/threads/sample/events", { events, limit: 500 });
  responses.set("/api/approvals", { approvals: [{
    thread_id: "sample", item_id: "demo", version: 1, state: "open", created_at: 1000,
    kind: "tool_permission", payload_json: { name: "sample", input: {} },
  }] });
}

async function checkRateLimit(page, output, width) {
  const measure = async selectors => {
    const sizes = await page.evaluate(list => list.map(selector => {
      const el = document.querySelector(selector);
      const { left, right } = el.getBoundingClientRect();
      return { selector, left, right, client: el.clientWidth, scroll: el.scrollWidth };
    }), ["html", ".thread-head", ...selectors]);
    console.table(sizes);
    for (const { selector, left, right, client, scroll } of sizes) {
      assert(left >= 0 && right <= width && client > 0 && client === scroll, selector);
    }
  };
  await page.locator(".conversation .reservation").waitFor();
  await measure([".conversation", ".conversation .banner", ".reservation"]);
  await page.screenshot({ path: join(output, width + "-banner.png") });
  await page.locator("#tab-overview").click();
  await measure([".overview", ".rate-policy", ".reservation"]);
}

async function measureWidth(page, width) {
  await page.locator(".mm-scroll svg").waitFor();
  await page.locator(".tool-group > details > summary").click();
  await page.locator(".tool-group-body summary").last().click();
  await page.locator(".tool-group-body .command").waitFor();
  await page.locator(".pinned-approvals .approval").waitFor();
  const sizes = await page.evaluate(() => {
    const selectors = ["html", ".timeline", ".message-main", ".message-main .md p",
      ".tool-group-body", ".pinned-approvals", ".approval", ".mm-scroll", ".md-table-wrap", ".md-code pre"];
    return selectors.flatMap(selector => {
      const elements = [...document.querySelectorAll(selector)];
      if (!elements.length) throw new Error(selector);
      return elements.map(el => {
        const { left, right } = el.getBoundingClientRect();
        const parent = el.closest(".message-main")?.getBoundingClientRect();
        el.scrollLeft = 100;
        const moved = el.scrollLeft;
        el.scrollLeft = 0;
        return { selector, client: el.clientWidth, scroll: el.scrollWidth, moved,
          fits: left >= (parent?.left ?? 0) && right <= (parent?.right ?? innerWidth),
          overflow: getComputedStyle(el).overflowX };
      });
    });
  });
  console.table(sizes);
  assert((await page.locator(".mm-scroll svg").boundingBox()).width > 800);
  for (const { selector, client, scroll, moved, fits, overflow } of sizes) {
    assert(fits && client > 0 && client <= width, selector);
    if ([".mm-scroll", ".md-table-wrap", ".md-code pre"].includes(selector)) {
      assert(scroll > client && moved > 0 && overflow === "auto", selector);
    } else {
      assert.equal(scroll, client, selector);
    }
  }
  assert(await page.locator(".timeline").evaluate(el => {
    el.scrollTop = 0;
    el.scrollTop = 100;
    return el.scrollTop > 0 && getComputedStyle(el).overflowY === "auto";
  }));
}

const output = await mkdtemp(join(process.env.ACZ_SCRATCH_DIR || tmpdir(), "preview-"));
console.log(output);
const browser = await chromium.launch({ channel: process.env.ACZ_BROWSER || "chrome", headless: true })
  .catch(error => {
    if (!checkWidth || !/not found|doesn't exist/i.test(error.message)) throw error;
    console.log("SKIP: ブラウザが見つかりません");
    process.exit(0);
  });
try {
  for (const width of preview.widths) {
    // 幅ごとに保存状態も分ける。未定義の要求を実サーバーへ流さない。
    const context = await browser.newContext({
      hasTouch: (checkWidth || checkPolicy) && width === 390,
      serviceWorkers: "block", viewport: { width, height: checkWidth && width === 1280 ? 800 : 844 }, acceptDownloads: false,
    });
    await context.routeWebSocket(/.*/, () => {});
    await context.route("**/*", route => {
      const request = route.request();
      const response = mockResponse(request.url(), request.method(), assets, responses);
      return response ? route.fulfill(response) : route.abort();
    });
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", error => errors.push(error));
    page.setDefaultTimeout(5000);
    await page.goto(origin + "/#/" + preview.route);
    await page.locator(preview.ready).waitFor();
    if (checkWidth) await measureWidth(page, width);
    if (checkPolicy) await checkRateLimit(page, output, width);
    for (const step of preview.steps) {
      if (step.action === "--shot") {
        await page.screenshot({ path: join(output, width + "-" + step.name + ".png"), animations: "disabled" });
        if (checkThread && step.name === "thread") {
          const a = await page.locator(".composer-bar .pill").boundingBox();
          const b = await page.getByRole("button", { name: "送信", exact: true }).boundingBox();
          assert(a && b && a.x + a.width <= b.x && b.x + b.width <= width &&
            Math.abs(a.y + a.height / 2 - b.y - b.height / 2) < 2, width + "px で送信ボタンの配置が不正です");
        }
      } else {
        const target = page.locator("css=" + step.selector);
        if (step.action === "--fill") await target.fill(step.value);
        if (step.action === "--click") await target.click();
        if (step.action === "--wait") await target.waitFor();
      }
    }
    if (checkThread) {
      thread.activity = "running";
      const sent = [];
      await page.route(origin + "/api/threads/sample/messages", route => {
        const { delivery } = route.request().postDataJSON();
        sent.push(delivery);
        return route.fulfill({ status: 201, json: { delivery: delivery === "now" ? "steered" : "staged" } });
      });
      await page.reload();
      const input = page.locator(".composer textarea");
      for (const name of ["キューに追加", "すぐに送信"]) {
        await input.fill("追加の指示");
        const button = page.getByRole("button", { name, exact: true });
        const box = await button.boundingBox();
        assert(box && box.x >= 0 && box.x + box.width <= width);
        await button.click();
        await page.waitForFunction(() => document.querySelector(".composer textarea")?.value === "");
      }
      assert.deepEqual(sent, ["queue", "now"]);
      thread.activity = "idle";
    }
    if (errors.length) throw errors[0];
    console.log(width + "px OK");
    await context.close();
  }
} finally {
  await browser.close();
}
