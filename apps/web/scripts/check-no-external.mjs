// ビルド成果物が外部の資源を読み込まないことを確かめる。
//
// - HTML と CSS: 外部の URL への参照（src、href、url()、@import）が 1 つも無いこと。
// - JavaScript: 文字列に出てくる URL のホストが、読み込みには使われない既知のものだけであること
//   （ライブラリのエラー文面にある説明ページと、XML 名前空間の識別子）。
import { readdirSync, readFileSync, statSync } from "node:fs";
import { extname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const dist = fileURLToPath(new URL("../dist/", import.meta.url));

// 読み込み先ではなく、文字列として含まれるだけのホスト。
const INERT_HOSTS = new Set(["react.dev", "www.w3.org"]);

function walk(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? walk(path) : [path];
  });
}

const problems = [];
const seenHosts = new Set();

for (const file of walk(dist)) {
  const ext = extname(file).toLowerCase();
  if (![".html", ".css", ".js", ".mjs", ".webmanifest", ".json", ".svg"].includes(ext)) continue;
  const text = readFileSync(file, "utf8");
  const name = relative(dist, file);

  if (ext === ".js" || ext === ".mjs") {
    for (const match of text.matchAll(/(?:https?:|wss?:)?\/\/([a-z0-9.-]+\.[a-z]{2,})(?=[/"'`:\s)\\]|$)/gi)) {
      const host = match[1].toLowerCase();
      seenHosts.add(host);
      if (!INERT_HOSTS.has(host)) problems.push(`${name}: 外部のホストへの参照 ${match[0]}`);
    }
    continue;
  }

  const patterns = [
    /(?:src|href|action|poster)\s*=\s*["']?\s*(?:https?:)?\/\/[^"'\s>]+/gi,
    /url\(\s*["']?\s*(?:https?:)?\/\/[^)]+\)/gi,
    /@import\s+["']?\s*(?:https?:)?\/\/[^;]+/gi,
    /"(?:src|start_url|scope|url)"\s*:\s*"(?:https?:)?\/\/[^"]+"/gi,
  ];
  for (const pattern of patterns) {
    for (const match of text.matchAll(pattern)) {
      // SVG の名前空間の宣言は読み込みではない。
      if (/xmlns/.test(text.slice(Math.max(0, match.index - 8), match.index))) continue;
      problems.push(`${name}: 外部の資源への参照 ${match[0]}`);
    }
  }
}

if (problems.length > 0) {
  console.error("外部の資源への参照が見つかりました:");
  for (const problem of problems) console.error(`  ${problem}`);
  process.exit(1);
}
const inert = [...seenHosts].sort().join(", ") || "なし";
console.log(`外部の資源への参照はありません（文字列として含まれるだけのホスト: ${inert}）`);
