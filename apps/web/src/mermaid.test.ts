import assert from "node:assert/strict";
import { test } from "node:test";
import { parseMermaid } from "./mermaid.ts";
import { renderMermaid } from "./mermaidRender.ts";

function graph(body: string) {
  const d = parseMermaid(body);
  assert.ok(d && "nodes" in d);
  return d;
}

test("フローの形、改行、辺、グループとコメント", () => {
  const d = graph(
    '%% 無視\nflowchart TD\nsubgraph g ["外"]\nsubgraph h [内]\ndirection LR\n' +
      'A["一<br>二<br/>三\\n四"] -->|進む| B(b) --- C{c} -.-> D([d]) -.- E[(e)] ==> F((f)) <--> G[[g]]\n' +
      "end\nend\nA & B -- 合流 --> H\nclass H red",
  );
  assert.deepEqual(
    d.nodes.map((n) => n.shape),
    ["rect", "rounded", "diamond", "stadium", "cylinder", "circle", "subroutine", "rect"],
  );
  assert.equal(d.nodes[0].label, "一\n二\n三\n四");
  assert.deepEqual(
    d.frames.map((f) => f.label),
    ["外", "内"],
  );
  assert.deepEqual(
    d.edges.map((e) => e.op),
    ["-->", "---", "-.->", "-.-", "==>", "<-->", "-->", "-->"],
  );
  assert.deepEqual(d.edges.map((e) => e.label).filter(Boolean), ["進む", "合流", "合流"]);
});

test("全方向でノードは重ならず表示範囲に収まり、循環に戻り辺がある", () => {
  for (const dir of ["TD", "TB", "LR", "RL", "BT"]) {
    const d = graph("graph " + dir + "\nA[長い日本語] & B[ASCII] --> C --> D --> A\nD --> D");
    assert.equal(d.edges.filter((e) => e.back).length, 2);
    const [x, y, w, h] = renderMermaid(d).props.viewBox.split(" ").map(Number);
    for (const a of d.nodes) {
      assert.ok(a.x - a.w / 2 >= x && a.x + a.w / 2 <= x + w && a.y - a.h / 2 >= y && a.y + a.h / 2 <= y + h);
      for (const b of d.nodes)
        if (a !== b) {
          assert.ok(Math.abs(a.x - b.x) * 2 >= a.w + b.w || Math.abs(a.y - b.y) * 2 >= a.h + b.h);
        }
    }
    assert.ok(d.nodes[0].w > d.nodes[1].w);
  }
});

test("状態の別名、開始と終了", () => {
  for (const header of ["stateDiagram", "stateDiagram-v2"]) {
    const d = graph(header + '\n[*] --> A\nstate "待機" as A\nA --> B : 実行\nB --> [*]');
    assert.deepEqual(
      d.nodes.map((n) => n.label),
      ["", "待機", "B", ""],
    );
    assert.equal(d.edges[1].label, "実行");
  }
});

test("シーケンスの参加者、各メッセージ、注記と入れ子", () => {
  const ops = ["->>", "-->>", "->", "-->", "-x", "--x"];
  const d = parseMermaid(
    "sequenceDiagram\nactor A as 利用者\nparticipant B as 窓口\nalt 条件\n" +
      ops.map((op) => "A" + op + "B: 本文").join("\n") +
      "\nelse\nopt 任意\nNote left of A: 左\nend\nend\nloop 反復\npar 並行\nNote right of B: 右\nand\nNote over A,B: 両方\nend\nend",
  );
  assert.ok(d && "people" in d);
  assert.deepEqual(
    d.people.map((p) => p.name),
    ["利用者", "窓口"],
  );
  assert.deepEqual(
    d.rows.slice(1, 7).map((r) => r.op),
    ops,
  );
  assert.doesNotMatch(renderMermaid(d).props.viewBox, /NaN|Infinity/);
});

test("未対応、構文エラー、上限超過と病的な行は速やかに断る", () => {
  const start = performance.now();
  for (const input of [
    "gantt",
    "erDiagram",
    "graph XX\nA",
    "graph LR\nA -->",
    "graph LR\nA[未完",
    "graph TD\nend",
    "sequenceDiagram\nalt 未完\nA->>B: 行",
    "sequenceDiagram\nelse\nparticipant A",
    "graph TD\nA\n%%" + "あ".repeat(18000),
    "graph TD\nA[" + " ".repeat(50000),
    "graph TD\n" + "subgraph x\n".repeat(3000),
    "graph TD\n" + "A & ".repeat(10000) + "B --> C",
    "graph TD\n" + Array.from({ length: 201 }, (_, i) => "N" + i).join("\n"),
    "graph TD\n" + "A-->B\n".repeat(401),
    "sequenceDiagram\n" + "A->B: x\n".repeat(401),
    "sequenceDiagram\n" + Array.from({ length: 51 }, (_, i) => "participant P" + i).join("\n"),
  ])
    assert.equal(parseMermaid(input), null);
  assert.ok(performance.now() - start < 2000);
});

test("文の区切りとコメントは引用したラベル内では文字になる", () => {
  const d = graph('graph LR; A["a;%%b"]-->B; B-->C %% 無視');
  assert.equal(d.nodes[0].label, "a;%%b");
  assert.equal(d.edges.length, 2);
});

test("上限ちょうどの入力とメッセージは表示できる", () => {
  assert.ok(parseMermaid("graph TD\nA\n%%".padEnd(51200, "x")));
  assert.ok(parseMermaid("sequenceDiagram\n" + "A->>B: 本文\n".repeat(400)));
  assert.equal(graph("graph TD\n" + "A-->B\n".repeat(400)).edges.length, 400);
});
