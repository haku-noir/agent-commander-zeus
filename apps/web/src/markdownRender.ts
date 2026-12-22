// Markdown の木を、画面の要素にする。
//
// 文字は、すべて React の文字ノードとして出す（HTML としては解釈されない）。
// `dangerouslySetInnerHTML` は使わない。

import { type ReactNode, createElement as h, useMemo, useState } from "react";

import { type Block, type Inline, parseMarkdown } from "./markdown.ts";

import { parseMermaid } from "./mermaid.ts";
import { renderMermaid } from "./mermaidRender.ts";

function inline(nodes: Inline[]): ReactNode[] {
  return nodes.map((node, key) => {
    switch (node.t) {
      case "text":
        return node.v;
      case "code":
        return h("code", { key, className: "md-inline-code" }, node.v);
      case "strong":
        return h("strong", { key }, inline(node.c));
      case "em":
        return h("em", { key }, inline(node.c));
      case "del":
        return h("del", { key }, inline(node.c));
      case "link":
        // 別のタブで開き、開いた先からこの画面を操作させない。
        return h(
          "a",
          { key, href: node.href, target: "_blank", rel: "noopener noreferrer" },
          inline(node.c),
        );
      case "br":
        return h("br", { key });
    }
  });
}

/** コードのブロック。写しを取るボタンを付ける。 */
function CodeBlock({ lang, code }: { lang: string; code: string }) {
  const [copied, setCopied] = useState(false);
  const [raw, setRaw] = useState(false);
  const mermaid = lang.trim().toLowerCase() === "mermaid";
  const diagram = useMemo(() => {
    const parsed = mermaid && parseMermaid(code);
    return parsed ? renderMermaid(parsed) : null;
  }, [mermaid, code]);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      // 写しを取れない環境では、何もしない。
    }
  };
  return h(
    "div",
    { className: "md-code" },
    h(
      "div",
      { className: "md-code-head" },
      h("span", { className: "md-code-lang" }, lang === "" ? "コード" : lang),
      diagram && h("span", { className: "md-toggle", role: "group", "aria-label": "図の表示形式" },
        h("button", { type: "button", "aria-label": "図を表示", "aria-pressed": !raw, onClick: () => setRaw(false) }, "図"),
        h("button", { type: "button", "aria-label": "コードを表示", "aria-pressed": raw, onClick: () => setRaw(true) }, "コード"),
      ),
      h(
        "button",
        { type: "button", className: "link", "aria-label": mermaid ? "コードをコピー" : undefined, onClick: () => void copy() },
        copied ? "コピーしました" : "コピー",
      ),
    ),
    mermaid && !diagram && h("div", { className: "mm-help" }, "この図は表示できないため、コードとして表示しています。"),
    diagram && !raw ? h("div", { className: "mm-scroll" }, diagram) : h("pre", null, h("code", null, code)),
  );
}

function block(node: Block, key: number): ReactNode {
  switch (node.t) {
    case "heading":
      // 画面の見出しの下に入るので、段を 2 つ下げる。見た目の大きさはクラスで決める。
      return h(
        `h${Math.min(6, node.level + 2)}`,
        { key, className: `md-heading md-h${node.level}` },
        inline(node.c),
      );
    case "para":
      return h("p", { key }, inline(node.c));
    case "code":
      return h(CodeBlock, { key, lang: node.lang, code: node.v });
    case "quote":
      return h("blockquote", { key }, node.c.map(block));
    case "list":
      return h(
        node.ordered ? "ol" : "ul",
        { key, ...(node.ordered && node.start !== 1 ? { start: node.start } : {}) },
        node.items.map((item, index) =>
          h(
            "li",
            { key: index },
            // 段落が 1 つだけの項目は、段落の余白を付けずに出す。
            item.length === 1 && item[0].t === "para" ? inline(item[0].c) : item.map(block),
          ),
        ),
      );
    case "table": {
      const style = (column: number) => {
        const align = node.align[column];
        return align ? { style: { textAlign: align } } : {};
      };
      return h(
        "div",
        { key, className: "md-table-wrap" },
        h(
          "table",
          null,
          h(
            "thead",
            null,
            h(
              "tr",
              null,
              node.head.map((cell, column) =>
                h("th", { key: column, scope: "col", ...style(column) }, inline(cell)),
              ),
            ),
          ),
          h(
            "tbody",
            null,
            node.rows.map((row, index) =>
              h(
                "tr",
                { key: index },
                row.map((cell, column) => h("td", { key: column, ...style(column) }, inline(cell))),
              ),
            ),
          ),
        ),
      );
    }
    case "hr":
      return h("hr", { key });
  }
}

/** Markdown の文章を、画面の要素にする。 */
export function renderMarkdown(source: string): ReactNode {
  return h("div", { className: "md" }, parseMarkdown(source).map(block));
}
