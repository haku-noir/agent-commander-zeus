import assert from "node:assert/strict";
import { test } from "node:test";
import {
  ATTACHMENT_ACCEPT, ATTACHMENT_TYPES, attachmentProblem, classifyAttachment,
  formatAttachmentSize, uploadAttachment,
} from "./api.ts";

test("選択できる拡張子は許可表と一致する", () => {
  const extensions = "png jpg jpeg webp gif pdf mp3 wav m4a aac ogg opus flac mp4 webm docx xlsx pptx odt ods odp md txt csv tsv json toml yaml yml xml log rs ts tsx js jsx mjs cjs py sql sh ps1 css ini cfg";
  assert.deepEqual(ATTACHMENT_ACCEPT.split(","), Object.keys(ATTACHMENT_TYPES));
  assert.deepEqual(ATTACHMENT_ACCEPT.split(",").sort(), extensions.split(" ").map(x => "." + x).sort());
});

test("拡張子を優先し、拡張子のない画像だけ MIME で補う", () => {
  for (const [ext, [kind]] of Object.entries(ATTACHMENT_TYPES)) {
    assert.equal(classifyAttachment("資料" + ext.toUpperCase(), "image/png"), kind);
    assert.equal(attachmentProblem(new File([], "資料" + ext), 0), null);
  }
  for (const [kind, extensions] of Object.entries({
    image: ["png", "jpg"], audio: ["mp3", "wav", "m4a"], video: ["mp4", "webm"],
    office: ["docx", "xlsx", "pptx", "odt", "ods", "odp"], pdf: ["pdf"], text: ["md", "toml", "rs"],
  })) {
    for (const ext of extensions) assert.equal(classifyAttachment("a." + ext, ""), kind);
  }
  assert.equal(classifyAttachment("clipboard", "image/png"), "image");
  assert.equal(classifyAttachment("clipboard", "image/svg+xml"), null);
  assert.equal(classifyAttachment("clipboard", "application/pdf"), null);
});

test("未対応の拡張子は画像 MIME でも拒否する", () => {
  for (const ext of ["svg", "html", "htm", "exe", "dll", "bat", "cmd", "zip"]) {
    const file = new File([], "a.png." + ext, { type: "image/png" });
    assert.equal(classifyAttachment(file.name, file.type), null);
    assert.match(attachmentProblem(file, 0)!, /種類/);
  }
});

test("25 MiB の 8 件目まで受け付け、超過理由を示す", () => {
  const file = { name: "a.pdf", type: "", size: 25 * 1024 * 1024 };
  assert.equal(attachmentProblem(file, 7), null);
  assert.match(attachmentProblem({ ...file, size: file.size + 1 }, 0)!, /25 MiB/);
  assert.match(attachmentProblem(file, 8)!, /8 件/);
});

test("バイト数を読みやすい単位で示す", () => {
  assert.equal(formatAttachmentSize(123), "123 B");
  assert.equal(formatAttachmentSize(120 * 1024), "120 KiB");
  assert.equal(formatAttachmentSize(2516582), "2.4 MiB");
});

test("受付表の MIME を優先し、ファイル名と本文を送る", async (t) => {
  for (const [ext, type, expected] of [
    ["md", "", "text/markdown"], ["toml", "", "application/toml"], ["rs", "", "text/plain"],
    ["md", "text/plain", "text/markdown"],
    ["csv", "application/vnd.ms-excel", "text/csv"],
    ["ts", "video/mp2t", "text/plain"],
    ["js", "text/javascript", "text/plain"],
    ["sh", "application/x-sh", "text/plain"],
    ["py", "text/x-python", "text/plain"],
    ["xml", "text/xml", "application/xml"],
    ["", "image/png", "image/png"],
    ["unknown", "", "application/octet-stream"],
  ]) {
    const file = new File(["本文"], ext ? "資料 #." + ext : "画像", { type });
    const attachment = { id: "a", filename: file.name, bytes: file.size, mime: expected };
    const mock = t.mock.method(globalThis, "fetch", async (url: string, init: RequestInit) => {
      assert.equal(url, "/api/threads/t/attachments");
      assert.equal(init.method, "POST");
      assert.equal(init.body, file);
      const headers = new Headers(init.headers);
      assert.equal(headers.get("Content-Type"), expected);
      assert.equal(headers.get("X-Attachment-Filename"), encodeURIComponent(file.name));
      return Response.json({ attachment }, { status: 201 });
    });
    assert.deepEqual(await uploadAttachment("t", file), attachment);
    mock.mock.restore();
  }
});

test("サーバーの拒否理由を日本語で示す", async (t) => {
  for (const [status, error, message] of [
    [415, "unsupported_media_type", /形式/], [413, "attachment_too_large", /25 MiB/],
    [400, "bad_request", /名前や内容/],
  ] as const) {
    const mock = t.mock.method(globalThis, "fetch", async () => Response.json({ error }, { status }));
    await assert.rejects(uploadAttachment("t", new File([], "a.md")), message);
    mock.mock.restore();
  }
});
