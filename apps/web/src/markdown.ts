// Markdown を、画面に出すための木にする。
//
// 生の HTML は解釈しない。`<script>` のようなタグも、ただの文字として木に入る。リンクにするのは
// `http://` と `https://` の URL だけで、画像は読み込まずに、名前だけを出す。

export type Inline =
  | { t: "text"; v: string }
  | { t: "code"; v: string }
  | { t: "strong"; c: Inline[] }
  | { t: "em"; c: Inline[] }
  | { t: "del"; c: Inline[] }
  | { t: "link"; href: string; c: Inline[] }
  | { t: "br" };

export type Align = "left" | "center" | "right" | null;

export type Block =
  | { t: "heading"; level: number; c: Inline[] }
  | { t: "para"; c: Inline[] }
  | { t: "code"; lang: string; v: string }
  | { t: "quote"; c: Block[] }
  | { t: "list"; ordered: boolean; start: number; items: Block[][] }
  | { t: "table"; head: Inline[][]; align: Align[]; rows: Inline[][][] }
  | { t: "hr" };

/** 入れ子の深さの上限。これより深いところは、解釈せずに文字として出す。 */
const MAX_DEPTH = 8;
/** 解釈する長さの上限（文字数）。これより長い文章は、原文のまま出す。 */
export const MAX_SOURCE_LENGTH = 400_000;

/**
 * リンクにしてよい URL なら、そのまま返す。それ以外は `null`。
 * 許すのは `http://` と `https://` だけ。`javascript:` や `data:` は通さない。
 */
export function safeUrl(raw: string): string | null {
  const url = raw.trim();
  // 空白や制御文字を挟んで、種類の名前をごまかす書き方を通さない。
  if (url === "" || /[\u0000- \u007f"<>`\\]/.test(url)) return null;
  return /^https?:\/\/[^/]/i.test(url) ? url : null;
}

const PUNCTUATION = /[!-/:-@[-`{-~]/;
const isWordChar = (ch: string | undefined) => ch !== undefined && /[0-9A-Za-z]/.test(ch);
const isSpace = (ch: string | undefined) => ch === undefined || /\s/.test(ch);

function pushText(out: Inline[], text: string) {
  if (text === "") return;
  const last = out[out.length - 1];
  if (last?.t === "text") last.v += text;
  else out.push({ t: "text", v: text });
}

/** `open` の位置から始まる括弧の、対になる閉じ括弧の位置。無ければ -1。 */
function matchBracket(source: string, open: number, left: string, right: string): number {
  let depth = 0;
  for (let i = open; i < source.length; i++) {
    const ch = source[i];
    if (ch === "\\") i++;
    else if (ch === left) depth++;
    else if (ch === right && --depth === 0) return i;
    else if (ch === "\n" && left === "(") return -1;
  }
  return -1;
}

/** 強調の閉じる印の位置。`mark` は `*`、`_`、`**`、`__`、`~~`。 */
function findClosing(source: string, from: number, mark: string): number {
  const ch = mark[0];
  for (let i = from; i < source.length; i++) {
    if (source[i] === "\\") {
      i++;
      continue;
    }
    if (source[i] === "`") {
      // コードの中の印は数えない。
      const end = source.indexOf("`", i + 1);
      if (end !== -1) i = end;
      continue;
    }
    if (!source.startsWith(mark, i)) continue;
    if (mark.length === 1) {
      // 2 つ並んだ印は、太字の印。
      if (source[i + 1] === ch) {
        i++;
        continue;
      }
      if (source[i - 1] === ch) continue;
    }
    if (isSpace(source[i - 1])) continue;
    // 語の途中の `_` は、強調の印にしない（`snake_case` など）。
    if (ch === "_" && isWordChar(source[i + mark.length])) continue;
    return i;
  }
  return -1;
}

/** `[文字](URL "題")` の括弧の中から、URL を取り出す。 */
function linkTarget(inside: string): string {
  const trimmed = inside.trim();
  const angled = /^<([^>]*)>/.exec(trimmed);
  if (angled) return angled[1];
  return trimmed.split(/\s+/)[0] ?? "";
}

const BARE_URL = /^https?:\/\/[^\s<>"'`]+/i;

/** 文の中の書式（強調、コード、リンク）を解釈する。 */
export function parseInline(source: string, depth = 0): Inline[] {
  const out: Inline[] = [];
  if (depth > MAX_DEPTH) {
    pushText(out, source);
    return out;
  }
  let i = 0;
  while (i < source.length) {
    const ch = source[i];
    const rest = source.slice(i);

    if (ch === "\\" && i + 1 < source.length && PUNCTUATION.test(source[i + 1])) {
      pushText(out, source[i + 1]);
      i += 2;
      continue;
    }
    if (ch === "\n") {
      out.push({ t: "br" });
      i++;
      continue;
    }
    if (ch === "`") {
      const run = /^`+/.exec(rest)?.[0] ?? "`";
      const end = source.indexOf(run, i + run.length);
      // 同じ長さの印で閉じているときだけ、コードにする。
      if (end !== -1 && source[end + run.length] !== "`") {
        let code = source.slice(i + run.length, end).replace(/\n/g, " ");
        if (code.length > 2 && code.startsWith(" ") && code.endsWith(" ")) code = code.slice(1, -1);
        out.push({ t: "code", v: code });
        i = end + run.length;
        continue;
      }
      pushText(out, run);
      i += run.length;
      continue;
    }
    if (ch === "[" || (ch === "!" && source[i + 1] === "[")) {
      const image = ch === "!";
      const open = image ? i + 1 : i;
      const close = matchBracket(source, open, "[", "]");
      if (close !== -1 && source[close + 1] === "(") {
        const end = matchBracket(source, close + 1, "(", ")");
        if (end !== -1) {
          const label = source.slice(open + 1, close);
          const href = safeUrl(linkTarget(source.slice(close + 2, end)));
          // 画像は読み込まない。名前を文字で出すだけにする。リンクにもしない。
          if (image) {
            out.push({ t: "text", v: `画像: ${label === "" ? "（名前なし）" : label}` });
          } else {
            const content = parseInline(label, depth + 1);
            if (href !== null) out.push({ t: "link", href, c: content });
            else content.forEach((node) => (node.t === "text" ? pushText(out, node.v) : out.push(node)));
          }
          i = end + 1;
          continue;
        }
      }
      pushText(out, ch);
      i++;
      continue;
    }
    if (ch === "<") {
      const auto = /^<(https?:\/\/[^\s<>]+)>/i.exec(rest);
      const href = auto ? safeUrl(auto[1]) : null;
      if (auto && href !== null) {
        out.push({ t: "link", href, c: [{ t: "text", v: auto[1] }] });
        i += auto[0].length;
        continue;
      }
      // それ以外の `<` は、ただの文字。タグとしては扱わない。
      pushText(out, ch);
      i++;
      continue;
    }
    if ((ch === "h" || ch === "H") && !isWordChar(source[i - 1])) {
      const bare = BARE_URL.exec(rest);
      if (bare) {
        // 文の終わりの句読点と、対になっていない閉じ括弧は、URL に含めない。
        let url = bare[0].replace(/[.,;:!?。、）」』】]+$/u, "");
        while (url.endsWith(")") && url.split("(").length < url.split(")").length) {
          url = url.slice(0, -1);
        }
        const href = safeUrl(url);
        if (href !== null) {
          out.push({ t: "link", href, c: [{ t: "text", v: url }] });
          i += url.length;
          continue;
        }
      }
    }
    if (ch === "*" || ch === "_" || ch === "~") {
      const double = source[i + 1] === ch;
      const mark = double ? ch + ch : ch;
      const usable =
        (ch !== "~" || double) &&
        !isSpace(source[i + mark.length]) &&
        (ch !== "_" || !isWordChar(source[i - 1]));
      if (usable) {
        const end = findClosing(source, i + mark.length + 1, mark);
        if (end !== -1) {
          const c = parseInline(source.slice(i + mark.length, end), depth + 1);
          out.push(ch === "~" ? { t: "del", c } : double ? { t: "strong", c } : { t: "em", c });
          i = end + mark.length;
          continue;
        }
      }
      pushText(out, mark);
      i += mark.length;
      continue;
    }
    pushText(out, ch);
    i++;
  }
  return out;
}

const FENCE = /^ {0,3}(`{3,}|~{3,})\s*([^`\s]*)[^`]*$/;
const HEADING = /^ {0,3}(#{1,6})(?:\s+(.*?))?(?:\s+#+)?\s*$/;
const RULE = /^ {0,3}(?:(?:\*\s*){3,}|(?:-\s*){3,}|(?:_\s*){3,})$/;
const QUOTE = /^ {0,3}>\s?/;
const ITEM = /^( {0,3})(?:([-*+])|(\d{1,9})([.)]))(?:\s+|$)/;
const TABLE_RULE = /^\s*\|?\s*:?-+:?\s*(?:\|\s*:?-+:?\s*)*\|?\s*$/;

/** 表の 1 行を、列に分ける。`\|` と、コードの中の `|` は区切りにしない。 */
function splitRow(line: string): string[] {
  const cells: string[] = [];
  let cell = "";
  let inCode = false;
  const body = line.trim();
  for (let i = 0; i < body.length; i++) {
    const ch = body[i];
    if (ch === "\\" && body[i + 1] === "|") {
      cell += "|";
      i++;
    } else if (ch === "`") {
      inCode = !inCode;
      cell += ch;
    } else if (ch === "|" && !inCode) {
      cells.push(cell);
      cell = "";
    } else {
      cell += ch;
    }
  }
  cells.push(cell);
  if (body.startsWith("|")) cells.shift();
  if (body.endsWith("|") && !body.endsWith("\\|")) cells.pop();
  return cells.map((text) => text.trim());
}

const alignOf = (cell: string): Align => {
  const left = cell.startsWith(":");
  const right = cell.endsWith(":");
  return left && right ? "center" : right ? "right" : left ? "left" : null;
};

/** 段落を終わらせる行か。 */
const startsBlock = (line: string) =>
  FENCE.test(line) || HEADING.test(line) || RULE.test(line) || QUOTE.test(line) || ITEM.test(line);

function parseBlocks(lines: string[], depth: number): Block[] {
  const blocks: Block[] = [];
  if (depth > MAX_DEPTH) {
    const text = lines.join("\n").trim();
    if (text !== "") blocks.push({ t: "para", c: [{ t: "text", v: text }] });
    return blocks;
  }
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (line.trim() === "") {
      i++;
      continue;
    }

    const fence = FENCE.exec(line);
    if (fence) {
      const mark = fence[1];
      const body: string[] = [];
      i++;
      // 閉じる印が無ければ、最後までをコードにする。
      while (i < lines.length && !new RegExp(`^ {0,3}${mark[0]}{${mark.length},}\\s*$`).test(lines[i])) {
        body.push(lines[i]);
        i++;
      }
      i++;
      blocks.push({ t: "code", lang: fence[2], v: body.join("\n") });
      continue;
    }

    const heading = HEADING.exec(line);
    if (heading) {
      blocks.push({ t: "heading", level: heading[1].length, c: parseInline(heading[2] ?? "") });
      i++;
      continue;
    }

    if (RULE.test(line)) {
      blocks.push({ t: "hr" });
      i++;
      continue;
    }

    if (QUOTE.test(line)) {
      const body: string[] = [];
      // 印の無い行も、空行までは引用の続きとして読む。
      while (i < lines.length && lines[i].trim() !== "" && (QUOTE.test(lines[i]) || body.length > 0)) {
        if (!QUOTE.test(lines[i]) && startsBlock(lines[i])) break;
        body.push(lines[i].replace(QUOTE, ""));
        i++;
      }
      blocks.push({ t: "quote", c: parseBlocks(body, depth + 1) });
      continue;
    }

    const first = ITEM.exec(line);
    if (first) {
      const ordered = first[3] !== undefined;
      const items: Block[][] = [];
      while (i < lines.length) {
        const item = ITEM.exec(lines[i]);
        if (!item || (item[3] !== undefined) !== ordered) break;
        // 項目の本文が始まる桁。続きの行は、この桁までの字下げを取って読む。
        const width = item[0].length;
        const body = [lines[i].slice(width)];
        i++;
        while (i < lines.length) {
          const next = lines[i];
          if (next.trim() === "") {
            // 空行のあとも字下げが続いていれば、同じ項目の続き。
            const after = lines[i + 1];
            if (after !== undefined && after.trim() !== "" && /^ {2,}/.test(after)) {
              body.push("");
              i++;
              continue;
            }
            break;
          }
          const indent = /^ */.exec(next)?.[0].length ?? 0;
          if (indent >= 2) {
            body.push(next.slice(Math.min(indent, width)));
          } else if (startsBlock(next)) {
            break;
          } else {
            body.push(next);
          }
          i++;
        }
        items.push(parseBlocks(body, depth + 1));
        // 項目の間の空行は読み飛ばす。次が同じ種類の項目でなければ、リストは終わり。
        let ahead = i;
        while (ahead < lines.length && lines[ahead].trim() === "") ahead++;
        const next = ahead < lines.length ? ITEM.exec(lines[ahead]) : null;
        if (!next || (next[3] !== undefined) !== ordered) break;
        i = ahead;
      }
      blocks.push({ t: "list", ordered, start: ordered ? Number(first[3]) : 1, items });
      continue;
    }

    if (line.includes("|") && i + 1 < lines.length && TABLE_RULE.test(lines[i + 1])) {
      const head = splitRow(line);
      const rule = splitRow(lines[i + 1]);
      if (head.length === rule.length) {
        const rows: Inline[][][] = [];
        i += 2;
        while (i < lines.length && lines[i].trim() !== "" && lines[i].includes("|")) {
          const cells = splitRow(lines[i]);
          // 列の数は、見出しに合わせる。
          rows.push(head.map((_, column) => parseInline(cells[column] ?? "")));
          i++;
        }
        blocks.push({
          t: "table",
          head: head.map((cell) => parseInline(cell)),
          align: rule.map(alignOf),
          rows,
        });
        continue;
      }
    }

    const body = [line];
    i++;
    while (i < lines.length && lines[i].trim() !== "" && !startsBlock(lines[i])) {
      if (lines[i].includes("|") && i + 1 < lines.length && TABLE_RULE.test(lines[i + 1])) break;
      body.push(lines[i]);
      i++;
    }
    blocks.push({ t: "para", c: parseInline(body.map((text) => text.trim()).join("\n")) });
  }
  return blocks;
}

/** Markdown の文章を、ブロックの並びにする。 */
export function parseMarkdown(source: string): Block[] {
  const text = source.replace(/\r\n?/g, "\n").replace(/\t/g, "    ");
  if (text.length > MAX_SOURCE_LENGTH) {
    return [{ t: "code", lang: "", v: text }];
  }
  return parseBlocks(text.split("\n"), 0);
}
