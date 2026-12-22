// Markdown の解釈と描画の試験。`npm test`（Node の標準の試験ランナー）で動かす。

import assert from "node:assert/strict";
import { test } from "node:test";

import { renderToStaticMarkup } from "react-dom/server";

import { type Block, parseInline, parseMarkdown, safeUrl } from "./markdown.ts";
import { renderMarkdown } from "./markdownRender.ts";

const html = (source: string) => renderToStaticMarkup(renderMarkdown(source));

/** 描画した結果に、動くものが 1 つも入っていないこと。 */
function assertInert(source: string) {
  const out = html(source);
  // 出てよい要素は、このレンダラが作るものだけ。
  const outside = out.replace(/<svg\b[^>]*>[\s\S]*?<\/svg>/g, svg => {
    for (const [, tag, attrs] of svg.matchAll(/<\/?([^\s/>]+)([^>]*)>/g)) {
      assert.match(tag, /^(svg|rect|path|text|tspan)$/);
      assert.doesNotMatch(attrs, /javascript:/i);
      const extra = attrs.replace(/\s+([\w:-]+)="[^"]*"/g, (_, name) => {
        assert.match(name, /^(class|width|height|viewBox|role|aria-label|x|y|rx|d)$/);
        return "";
      });
      assert.match(extra, /^\/?$/);
    }
    return "";
  });
  const tags = [...outside.matchAll(/<\/?([a-zA-Z][a-zA-Z0-9]*)/g)].map((m) => m[1].toLowerCase());
  const allowed = new Set([
    "div", "p", "span", "strong", "em", "del", "code", "pre", "a", "br", "hr", "ul", "ol", "li",
    "blockquote", "table", "thead", "tbody", "tr", "th", "td", "button", "h3", "h4", "h5", "h6",
  ]);
  for (const tag of tags) assert.ok(allowed.has(tag), `思わぬ要素 <${tag}>: ${out}`);
  // イベントの属性と、読み込みを起こす属性が無い。
  assert.doesNotMatch(out, /<[^>]*\son[a-z]+\s*=/i, out);
  assert.doesNotMatch(out, /<[^>]*\s(?:src|srcset|srcdoc|action|formaction|style)\s*=\s*"(?!text-align)/i, out);
  // リンクの先は、http か https だけ。
  for (const match of out.matchAll(/href="([^"]*)"/g)) {
    assert.match(match[1], /^https?:\/\//, `思わぬリンク: ${match[1]}`);
  }
  return out;
}

test("見出しは、段を下げて、大きさのクラスを付ける", () => {
  const blocks = parseMarkdown("# 題\n\n## 節 ##\n\n####### 7 つは見出しではない");
  assert.deepEqual(blocks[0], { t: "heading", level: 1, c: [{ t: "text", v: "題" }] });
  assert.deepEqual(blocks[1], { t: "heading", level: 2, c: [{ t: "text", v: "節" }] });
  assert.equal(blocks[2].t, "para");
  assert.equal(html("# 題"), '<div class="md"><h3 class="md-heading md-h1">題</h3></div>');
  assert.match(html("###### 小"), /<h6 class="md-heading md-h6">小<\/h6>/);
});

test("段落の中の改行は、改行として出す", () => {
  assert.equal(html("一行目\n二行目\n\n次の段落"), '<div class="md"><p>一行目<br/>二行目</p><p>次の段落</p></div>');
});

test("太字、斜体、取り消し線、コード", () => {
  assert.equal(
    html("**太字** と *斜体* と ~~消す~~ と `a < b`"),
    '<div class="md"><p><strong>太字</strong> と <em>斜体</em> と <del>消す</del> と <code class="md-inline-code">a &lt; b</code></p></div>',
  );
  assert.match(html("__太字__ と _斜体_"), /<strong>太字<\/strong> と <em>斜体<\/em>/);
  assert.match(html("**外 *中* 外**"), /<strong>外 <em>中<\/em> 外<\/strong>/);
  // 語の途中の `_` と、対にならない印は、そのまま出す。
  assert.match(html("snake_case_name と 2 * 3 * 4"), /<p>snake_case_name と 2 \* 3 \* 4<\/p>/);
  assert.match(html("\\*印のまま\\*"), /<p>\*印のまま\*<\/p>/);
  assert.match(html("`` a`b ``"), /<code class="md-inline-code">a`b<\/code>/);
  // コードの中の印は、書式にしない。
  assert.match(html("`**x**`"), /<code class="md-inline-code">\*\*x\*\*<\/code>/);
});

test("箇条書きと番号リスト、入れ子", () => {
  const out = html("- 一\n- 二\n  - 二の一\n  - 二の二\n- 三\n\n3. 三番\n4. 四番");
  assert.equal(
    out,
    '<div class="md"><ul><li>一</li><li><p>二</p><ul><li>二の一</li><li>二の二</li></ul></li><li>三</li></ul>' +
      '<ol start="3"><li>三番</li><li>四番</li></ol></div>',
  );
  const list = parseMarkdown("1. a\n2. b")[0] as Extract<Block, { t: "list" }>;
  assert.equal(list.ordered, true);
  assert.equal(list.start, 1);
  assert.equal(list.items.length, 2);
  // 種類の違う印は、別のリストになる。
  assert.equal(parseMarkdown("- a\n1. b").length, 2);
  // 項目の中に、続きの段落とコードを置ける。
  const nested = html("- 項目\n\n  続きの段落\n\n  ```\n  code\n  ```\n- 次");
  assert.match(nested, /<li><p>項目<\/p><p>続きの段落<\/p><div class="md-code">/);
  assert.match(nested, /<li>次<\/li>/);
});

test("表は、列のそろえ方と、足りない列を扱う", () => {
  const source = "| 名前 | 値 | 備考 |\n|:--|--:|:-:|\n| a | 1 | `x|y` |\n| b \\| c | 2 |";
  const table = parseMarkdown(source)[0] as Extract<Block, { t: "table" }>;
  assert.equal(table.t, "table");
  assert.deepEqual(table.align, ["left", "right", "center"]);
  assert.equal(table.rows.length, 2);
  assert.deepEqual(table.rows[0][2], [{ t: "code", v: "x|y" }]);
  assert.deepEqual(table.rows[1][0], [{ t: "text", v: "b | c" }]);
  assert.deepEqual(table.rows[1][2], []);
  const out = html(source);
  assert.match(out, /<div class="md-table-wrap"><table><thead><tr><th scope="col" style="text-align:left">名前<\/th>/);
  assert.match(out, /<td style="text-align:right">1<\/td>/);
  // 区切りの行が無ければ、表にしない。
  assert.equal(parseMarkdown("a | b\nc | d")[0].t, "para");
});

test("引用と区切り線", () => {
  assert.equal(
    html("> 引用の一行目\n> **二行目**\n\n---\n\n後ろ"),
    '<div class="md"><blockquote><p>引用の一行目<br/><strong>二行目</strong></p></blockquote><hr/><p>後ろ</p></div>',
  );
  assert.match(html("> 外\n> > 中"), /<blockquote><p>外<\/p><blockquote><p>中<\/p><\/blockquote><\/blockquote>/);
});

test("コードのブロックは、中身をそのまま出し、写しを取るボタンを付ける", () => {
  const source = "```rust\nfn main() {\n    println!(\"<b>&amp;</b>\");\n}\n```\n\n後ろ";
  const blocks = parseMarkdown(source);
  assert.deepEqual(blocks[0], {
    t: "code",
    lang: "rust",
    v: 'fn main() {\n    println!("<b>&amp;</b>");\n}',
  });
  const out = html(source);
  assert.match(out, /<span class="md-code-lang">rust<\/span><button type="button" class="link">コピー<\/button>/);
  assert.match(out, /<pre><code>fn main\(\) \{\n {4}println!\(&quot;&lt;b&gt;&amp;amp;&lt;\/b&gt;&quot;\);\n\}<\/code><\/pre>/);
  // 中の Markdown は解釈しない。閉じる印が無ければ、最後までをコードにする。
  assert.deepEqual(parseMarkdown("~~~\n# 見出しではない\n**太字ではない**"), [
    { t: "code", lang: "", v: "# 見出しではない\n**太字ではない**" },
  ]);
  // 長い印で囲めば、中に短い印を書ける。
  assert.deepEqual(parseMarkdown("````\n```\n中\n```\n````")[0], { t: "code", lang: "", v: "```\n中\n```" });
});

test("リンクは http と https だけで、別のタブで開く", () => {
  assert.equal(
    html("[設計](https://example.com/a?b=1&c=2) を見る"),
    '<div class="md"><p><a href="https://example.com/a?b=1&amp;c=2" target="_blank" rel="noopener noreferrer">設計</a> を見る</p></div>',
  );
  assert.match(html("<https://example.com/x>"), /<a href="https:\/\/example\.com\/x" target="_blank" rel="noopener noreferrer">/);
  // そのまま書いた URL もリンクにする。文の終わりの句読点は含めない。
  assert.match(html("詳しくは https://example.com/a(b). を参照。"), /href="https:\/\/example\.com\/a\(b\)"[^>]*>https:\/\/example\.com\/a\(b\)<\/a>\. を参照。/);
  assert.match(html("（https://example.com/a）"), /href="https:\/\/example\.com\/a"/);
  assert.equal(safeUrl("https://example.com/"), "https://example.com/");
  assert.equal(safeUrl("  HTTP://Example.com/a  "), "HTTP://Example.com/a");
  for (const bad of [
    "javascript:alert(1)",
    "JaVaScRiPt:alert(1)",
    " javascript:alert(1)",
    "java\nscript:alert(1)",
    "java\tscript:alert(1)",
    "data:text/html,<script>alert(1)</script>",
    "vbscript:msgbox(1)",
    "file:///etc/passwd",
    "//example.com/a",
    "/relative",
    "https://",
    "https:///x",
    'https://example.com/"onmouseover="alert(1)',
    "https://example.com/ x",
    "",
  ]) {
    assert.equal(safeUrl(bad), null, bad);
  }
});

test("危ない URL のリンクは、文字だけを出す", () => {
  for (const source of [
    "[押して](javascript:alert(1))",
    "[押して](JAVASCRIPT:alert(1))",
    "[押して](  javascript:alert(1)  )",
    "[押して](<javascript:alert(1)>)",
    "[押して](data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==)",
    "[押して](vbscript:msgbox(1))",
    '[押して](https://example.com/"onclick="alert(1))',
    "<javascript:alert(1)>",
    "[押して](&#106;avascript:alert(1))",
  ]) {
    const out = assertInert(source);
    assert.doesNotMatch(out, /<a\s/, `${source} → ${out}`);
  }
  assert.equal(html("[押して](javascript:alert(1))"), '<div class="md"><p>押して</p></div>');
});

test("生の HTML は解釈せず、文字として出す", () => {
  assert.equal(
    html("<script>alert(1)</script>"),
    '<div class="md"><p>&lt;script&gt;alert(1)&lt;/script&gt;</p></div>',
  );
  assert.equal(
    html('<img src=x onerror="alert(1)">'),
    '<div class="md"><p>&lt;img src=x onerror=&quot;alert(1)&quot;&gt;</p></div>',
  );
  for (const source of [
    "<script>alert(1)</script>",
    "<SCRIPT SRC=https://example.com/x.js></SCRIPT>",
    '<img src=x onerror="alert(1)">',
    "<img src=x onerror=alert(1)//",
    '<svg onload="alert(1)"><circle/></svg>',
    '<iframe src="javascript:alert(1)"></iframe>',
    '<a href="javascript:alert(1)">x</a>',
    "<details open ontoggle=alert(1)>",
    '<style>@import "https://example.com/x.css";</style>',
    '<math><mtext><img src onerror=alert(1)></mtext></math>',
    "# <script>alert(1)</script>",
    "- <img src=x onerror=alert(1)>",
    "> <script>alert(1)</script>",
    "| <script>alert(1)</script> | b |\n|--|--|\n| <img src=x onerror=alert(1)> | d |",
    "**<script>alert(1)</script>**",
    "[<img src=x onerror=alert(1)>](https://example.com/)",
    "`<script>alert(1)</script>`",
    "```html\n<script>alert(1)</script>\n```",
    "```\"><script>alert(1)</script>\ncode\n```",
    "&lt;script&gt;alert(1)&lt;/script&gt;",
    "<scr<script>ipt>alert(1)</scr</script>ipt>",
  ]) {
    const out = assertInert(source);
    assert.doesNotMatch(out, /<script|<img|<svg|<iframe|<style|<math|<details/i, `${source} → ${out}`);
  }
});

test("画像は読み込まず、名前だけを出す", () => {
  const out = assertInert("![図 1](https://example.com/a.png) と ![危ない](javascript:alert(1)) と ![](data:image/png;base64,AAAA)");
  assert.doesNotMatch(out, /<img/);
  assert.match(out, /<a href="https:\/\/example\.com\/a\.png" target="_blank" rel="noopener noreferrer">画像: 図 1<\/a>/);
  assert.match(out, /と 画像: 危ない と 画像: （名前なし）/);
});

test("深い入れ子と長い入力でも止まらない", () => {
  const deep = `${"> ".repeat(50)}底`;
  assert.match(html(deep), /底/);
  assert.match(html(`${"*a ".repeat(2000)}`), /a/);
  assert.match(html("[".repeat(3000)), /\[/);
  assert.match(html(`a ${"`".repeat(3001)}`), /`/);
  assert.match(html(`${"`a".repeat(3000)}`), /a/);
  const nested = parseInline(`${"**a ".repeat(30)}${"**".repeat(30)}`);
  assert.ok(nested.length > 0);
  const long = "あ".repeat(400_001);
  assert.deepEqual(parseMarkdown(long), [{ t: "code", lang: "", v: long }]);
});

test("mermaid は図を先に表示し、原文への切替とコピーができる", () => {
  for (const lang of ["Mermaid", " mermaid "]) {
    const out = assertInert("~~~"+lang+"\ngraph LR\nA[開始<br>次] --> B\n~~~");
    assert.match(out, /<svg .*role="img" aria-label="フローチャート"/);
    assert.match(out, /開始<\/tspan><tspan[^>]*>次/);
    assert.match(out, /aria-pressed="true">図/);
    assert.match(out, /コードを表示/);
    assert.match(out, /コードをコピー/);
    assert.doesNotMatch(out, /<pre/);
  }
  assert.doesNotMatch(html("~~~ts\ngraph LR\nA --> B\n~~~"), /svg|図を表示|表示できない/);
  for (const body of ["gantt", "graph LR\nA -->", "graph TD\n"+"あ".repeat(18000)]) {
    assert.match(assertInert("~~~mermaid\n"+body+"\n~~~"), /表示できない.*<pre><code>/);
  }
});

test("図のラベルは文字だけにし、装飾と click の指示を捨てる", () => {
  const attack = '<script>1</script><img onerror=alert(1)>javascript:bad';
  for (const body of [
    'flowchart TD\nA["'+attack+'"] --> B\nclick A "javascript:ignored"\nclassDef evil '+attack+
      '\nstyle B '+attack+'\nclass A evil',
    'sequenceDiagram\nA->>B: '+attack,
    'stateDiagram-v2\n[*] --> A : '+attack,
  ]) {
    const out = assertInert("~~~mermaid\n"+body+"\n~~~");
    assert.match(out, /<svg /);
    assert.match(out, /&lt;script&gt;1&lt;\/script&gt;&lt;img onerror=alert\(1\)&gt;javascript:bad/);
    assert.doesNotMatch(out, /evil|ignored|<a\b|<script|<img/);
    assert.equal(out.split("javascript:bad").length, 2);
  }
});
