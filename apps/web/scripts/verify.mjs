import { spawnSync } from "node:child_process";
import { lstatSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const web = fileURLToPath(new URL("../", import.meta.url));

export function verificationSteps(modules) {
  if (modules?.isSymbolicLink()) {
    throw new Error("node_modules にジャンクションやシンボリックリンクは使えません。リンクのない状態で npm run verify を実行すると、この worktree に依存パッケージを展開します。");
  }
  if (modules && !modules.isDirectory()) {
    throw new Error("node_modules がディレクトリではありません。");
  }
  const steps = [["run", "build"], ["test"]];
  if (!modules) steps.unshift(["ci", "--offline", "--no-audit", "--no-fund"]);
  return steps;
}

export function npmCommand(cli, platform) {
  if (cli) return { command: process.execPath, prefix: [cli], shell: false };
  const windows = platform === "win32";
  return { command: windows ? "npm.cmd" : "npm", prefix: [], shell: windows };
}

function verify() {
  // リンク先が存在しない場合も、リンク自体を検出する。
  const modules = lstatSync(join(web, "node_modules"), { throwIfNoEntry: false });
  const { command, prefix, shell } = npmCommand(process.env.npm_execpath, process.platform);
  for (const args of verificationSteps(modules)) {
    const result = spawnSync(command, [...prefix, ...args], {
      cwd: web, stdio: "inherit", shell,
      env: { ...process.env, npm_config_offline: "true" },
    });
    if (result.error) throw result.error;
    if (result.status !== 0) {
      if (args[0] === "ci") {
        throw new Error("オフライン展開に失敗しました。ENOTCACHED の場合は npm キャッシュに必要なパッケージがありません。");
      }
      return result.status ?? 1;
    }
  }
  return 0;
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  try {
    process.exitCode = verify();
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
