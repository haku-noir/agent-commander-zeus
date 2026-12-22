import assert from "node:assert/strict";
import { lstatSync, mkdirSync, mkdtempSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { npmCommand, verificationSteps } from "./verify.mjs";

test("node_modules がないときだけオフライン展開し、build、test の順に進む", () => {
  const checks = [["run", "build"], ["test"]];
  assert.deepEqual(verificationSteps(undefined), [
    ["ci", "--offline", "--no-audit", "--no-fund"], ...checks,
  ]);
  assert.deepEqual(verificationSteps(lstatSync(import.meta.dirname)), checks);
  assert.throws(() => verificationSteps(lstatSync(new URL(import.meta.url))), /ディレクトリ/);
});

for (const type of process.platform === "win32" ? ["junction", "dir"] : ["dir"]) {
  test(`node_modules のリンクを拒否する（${type}）`, (t) => {
    const root = mkdtempSync(join(process.env.ACZ_SCRATCH_DIR || tmpdir(), "verify-"));
    t.after(() => rmSync(root, { recursive: true, force: true }));
    const target = join(root, "target");
    const link = join(root, "node_modules");
    mkdirSync(target);
    try {
      symlinkSync(target, link, type);
    } catch (error) {
      if (process.platform === "win32" && type === "dir" && error.code === "EPERM") {
        return t.skip("シンボリックリンクの作成権限がないため、junction で確認");
      }
      throw error;
    }
    assert.throws(() => verificationSteps(lstatSync(link)), /ジャンクション.*npm run verify/);
  });
}

test("npm_execpath を優先し、未設定の Windows だけシェルを使う", () => {
  for (const platform of ["win32", "linux"]) {
    assert.deepEqual(npmCommand("npm-cli.js", platform), {
      command: process.execPath, prefix: ["npm-cli.js"], shell: false,
    });
  }
  assert.deepEqual(npmCommand(undefined, "win32"), { command: "npm.cmd", prefix: [], shell: true });
  assert.deepEqual(npmCommand(undefined, "linux"), { command: "npm", prefix: [], shell: false });
});
