// 入力の文字列はラベルと解析用の識別子にだけ使う。
export type Box = { x: number; y: number; w: number; h: number; label: string; shape: string };
type Node = Box & { rank: number };
type Edge = { from: Node; to: Node; op: string; label: string; back: boolean };
type Group = { title: string; members: Set<Node>; depth: number };

function valid(value: unknown): asserts value {
  if (!value) throw new SyntaxError();
}

function label(s: string) {
  s = s.trim();
  if (s.startsWith('"')) {
    valid(s.length >= 2 && s.endsWith('"'));
    s = s.slice(1, -1);
  }
  const text = s.replace(/<br\s*\/?>|\\n/gi, "\n");
  valid(text.length <= 1024 && text.split("\n").length <= 32);
  return text;
}

export function size(text: string) {
  const lines = text.split("\n");
  const w = Math.max(
    ...lines.map((line) => {
      let width = 0;
      for (const c of line) width += c.charCodeAt(0) > 127 ? 15 : /[MW@]/.test(c) ? 12 : 8;
      return width;
    }),
  );
  return { w: w + 16, h: lines.length * 18 + 8 };
}

const shapes = [
  ["([", "])", "stadium"],
  ["[(", ")]", "cylinder"],
  ["((", "))", "circle"],
  ["[[", "]]", "subroutine"],
  ["[", "]", "rect"],
  ["(", ")", "rounded"],
  ["{", "}", "diamond"],
];

function graph(lines: string[], state: boolean, direction: string) {
  const ids = new Map<string, Node>();
  const edges: Edge[] = [];
  const groups: Group[] = [];
  const stack: Group[] = [];
  function node(id: string) {
    let n = ids.get(id);
    if (!n) {
      valid(ids.size < 200);
      n = { x: 0, y: 0, w: 0, h: 0, rank: 0, label: label(id), shape: state ? "rounded" : "rect" };
      ids.set(id, n);
    }
    for (const group of stack) group.members.add(n);
    return n;
  }

  for (let rest of lines) {
    if (/^(?:click|classDef|class|style|direction)\s/.test(rest)) continue;
    const sub = /^subgraph\s+([\p{L}\p{N}_.-]+)(?:\s*\[(.*)\])?$/u.exec(rest);
    if (!state && sub) {
      valid(stack.length < 12 && groups.length < 100);
      const group = { title: label(sub[2] ?? sub[1]), members: new Set<Node>(), depth: stack.length };
      groups.push(group);
      stack.push(group);
      continue;
    }
    if (rest === "end") {
      valid(stack.pop()?.members.size);
      continue;
    }
    valid(rest !== "subgraph");
    const alias = /^state\s+"([^"]+)"\s+as\s+([\p{L}\p{N}_.-]+)$/u.exec(rest);
    if (state && alias) {
      node(alias[2]).label = label(alias[1]);
      continue;
    }
    // 常に先頭だけを読み、消費した分を進める。
    function take(count: number) {
      rest = rest.slice(count).trimStart();
    }
    function endpoints(start: boolean) {
      const result: Node[] = [];
      do {
        if (result.length) take(1);
        valid(result.length < 200);
        if (state && rest.startsWith("[*]")) {
          take(3);
          const n = node(start ? "*start" : "*end");
          n.shape = start ? "start" : "end";
          n.label = "";
          result.push(n);
          continue;
        }
        const id = /^[\p{L}\p{N}_.]+(?:-(?=[\p{L}\p{N}_])[\p{L}\p{N}_.]+)*/u.exec(rest)?.[0];
        valid(id);
        take(id.length);
        const n = node(id);
        const shape = shapes.find(([open]) => rest.startsWith(open));
        if (!state && shape) {
          const [open, close, kind] = shape;
          take(open.length);
          const quoted = rest.startsWith('"');
          const end = rest.indexOf(quoted ? '"' + close : close, quoted ? 1 : 0);
          valid(end >= 0);
          n.shape = kind;
          n.label = label(rest.slice(0, end + Number(quoted)));
          take(end + Number(quoted) + close.length);
        }
        result.push(n);
      } while (!state && rest.startsWith("&"));
      return result;
    }
    let left = endpoints(true);
    let linked = false;
    while (rest) {
      valid(!state || !linked);
      let op = /^(?:<-->|-->|---|-\.->|-\.-|==>)/.exec(rest)?.[0];
      let text = "";
      if (!state && /^--\s/.test(rest)) {
        const end = rest.indexOf("-->", 3);
        valid(end > 3);
        text = label(rest.slice(2, end));
        take(end + 3);
        op = "-->";
      } else {
        valid(op && (!state || op === "-->"));
        take(op.length);
        if (!state && rest.startsWith("|")) {
          const end = rest.indexOf("|", 1);
          valid(end > 1);
          text = label(rest.slice(1, end));
          take(end + 1);
        }
      }
      const right = endpoints(false);
      if (state && rest.startsWith(":")) {
        text = label(rest.slice(1));
        rest = "";
      }
      valid(edges.length + left.length * right.length <= 400);
      for (const from of left)
        for (const to of right) {
          edges.push({ from, to, op, label: text, back: false });
        }
      linked = true;
      left = right;
    }
    valid(linked || (left.length === 1 && left[0].shape !== "start"));
  }
  valid(!stack.length && ids.size);
  const nodes = [...ids.values()];
  const horizontal = direction === "LR" || direction === "RL";
  const reverse = direction === "RL" || direction === "BT";

  // 深さ優先探索で戻り辺を除き、逆終了順で最長経路を求める。
  const active = new Set<Node>();
  const seen = new Set<Node>();
  const order: Node[] = [];
  function visit(n: Node) {
    if (seen.has(n)) return;
    seen.add(n);
    active.add(n);
    for (const e of edges)
      if (e.from === n) {
        e.back = active.has(e.to);
        if (!e.back) visit(e.to);
      }
    active.delete(n);
    order.push(n);
  }
  nodes.forEach(visit);
  for (const n of order.reverse())
    for (const e of edges) {
      if (e.from === n && !e.back) e.to.rank = Math.max(e.to.rank, n.rank + 1);
    }
  const rows: Node[][] = [];
  for (const n of nodes) {
    const { w, h } = size(n.label);
    n.w = Math.max(64, w + 24);
    n.h = h + 18;
    if (n.shape === "diamond") {
      n.w *= 1.7;
      n.h *= 1.7;
    }
    if (n.shape === "circle") n.w = n.h = Math.ceil(Math.hypot(w, h)) + 12;
    if (n.shape === "start" || n.shape === "end") n.w = n.h = 20;
    (rows[n.rank] ??= []).push(n);
  }
  if (reverse) rows.reverse();
  const depth = Math.max(0, ...groups.map((g) => g.depth + 1));
  const gap = 44 + depth * 42;
  const along = horizontal ? "w" : "h";
  const across = horizontal ? "h" : "w";
  const span = (row: Node[]) => row.reduce((sum, n) => sum + n[across] + gap, -gap);
  const breadth = Math.max(...rows.map(span));
  const spacing = gap + Math.max(12, ...edges.filter((e) => e.label).map((e) => size(e.label)[along]));
  let pos = 0;
  for (const row of rows) {
    const thick = Math.max(...row.map((n) => n[along]));
    let cross = (breadth - span(row)) / 2;
    for (const n of row) {
      n[horizontal ? "x" : "y"] = pos + thick / 2;
      n[horizontal ? "y" : "x"] = cross + n[across] / 2;
      cross += n[across] + gap;
    }
    pos += thick + spacing;
  }
  const frames: Box[] = groups.map((g) => {
    const list = [...g.members];
    const pad = 14 * (depth - g.depth);
    const l = Math.min(...list.map((n) => n.x - n.w / 2)) - pad;
    const r = Math.max(...list.map((n) => n.x + n.w / 2)) + pad;
    const top = Math.min(...list.map((n) => n.y - n.h / 2)) - pad * 2;
    const bottom = Math.max(...list.map((n) => n.y + n.h / 2)) + pad;
    return {
      x: (l + r) / 2,
      y: (top + bottom) / 2,
      w: Math.max(r - l, size(g.title).w + 12),
      h: bottom - top,
      label: g.title,
      shape: "frame",
    };
  });
  return { kind: state ? "状態遷移図" : "フローチャート", nodes, edges, frames, horizontal, reverse };
}

type Row = { op: string; label: string; from: number; to: number; depth: number };

function sequence(lines: string[]) {
  const people = new Map<string, { name: string; actor: boolean; index: number }>();
  function person(id: string) {
    valid(/^[\p{L}\p{N}_.-]+$/u.test(id));
    if (!people.has(id)) {
      valid(people.size < 50);
      people.set(id, { name: label(id), actor: false, index: people.size });
    }
    return people.get(id)!;
  }
  const rows: Row[] = [];
  const stack: string[] = [];
  let messages = 0;
  for (const line of lines) {
    const declaration = /^(participant|actor)\s+(\S+)(?:\s+as\s+(.+))?$/.exec(line);
    if (declaration) {
      const p = person(declaration[2]);
      p.actor = declaration[1] === "actor";
      if (declaration[3]) p.name = label(declaration[3]);
      continue;
    }
    valid(rows.length < 800);
    const block = /^(alt|else|opt|loop|par|and|end)(?:\s+(.*))?$/.exec(line);
    if (block) {
      const [, op, title] = block;
      if (op === "end") valid(!title && stack.pop());
      else if (op === "else" || op === "and") valid(stack.at(-1) === (op === "else" ? "alt" : "par"));
      else {
        valid(stack.length < 12);
        stack.push(op);
      }
      rows.push({ op, label: label(line), from: 0, to: 0, depth: stack.length });
      continue;
    }
    const colon = line.indexOf(":");
    valid(colon > 0);
    const head = line.slice(0, colon).trim();
    const text = label(line.slice(colon + 1));
    const note = /^Note\s+(left of|right of|over)\s+([^,\s]+)(?:\s*,\s*([^,\s]+))?$/i.exec(head);
    if (note) {
      const op = note[1].toLowerCase();
      valid(!note[3] || op === "over");
      rows.push({
        op,
        label: text,
        from: person(note[2]).index,
        to: person(note[3] ?? note[2]).index,
        depth: 0,
      });
      continue;
    }
    const arrow = /--?>>?|--?x/.exec(head);
    valid(arrow && ++messages <= 400);
    const from = person(head.slice(0, arrow.index).trim()).index;
    const to = person(head.slice(arrow.index + arrow[0].length).trim()).index;
    rows.push({ op: arrow[0], from, to, label: text, depth: 0 });
  }
  valid(!stack.length && people.size);
  return { kind: "シーケンス図" as const, people: [...people.values()], rows };
}

export function parseMermaid(source: string) {
  try {
    valid(source.length <= 51200 && new TextEncoder().encode(source).length <= 51200);
    const lines: string[] = [];
    for (const raw of source.split(/\r?\n/)) {
      const line = raw.trim();
      if (!line || line.startsWith("%%")) continue;
      // 注記とメッセージの本文ではセミコロンも文字として扱う。
      if (
        lines[0] === "sequenceDiagram" ||
        lines[0]?.startsWith("stateDiagram") ||
        /^(click|classDef|class|style)\s/.test(line)
      ) {
        lines.push(line);
        continue;
      }
      let start = 0,
        quoted = false,
        depth = 0;
      for (let i = 0; i <= line.length; i++) {
        const c = line[i];
        if (c === '"') quoted = !quoted;
        if (!quoted && c) {
          if ("[({".includes(c)) depth++;
          if ("])}".includes(c)) depth--;
        }
        const comment = !quoted && !depth && line.startsWith("%%", i);
        if (comment || !c || (!quoted && !depth && c === ";")) {
          const part = line.slice(start, i).trim();
          if (part) lines.push(part);
          if (comment) break;
          start = i + 1;
        }
      }
    }
    const header = lines.shift();
    valid(header);
    if (header === "sequenceDiagram") return sequence(lines);
    if (/^stateDiagram(?:-v2)?$/.test(header)) return graph(lines, true, "TD");
    const match = /^(?:flowchart|graph)\s+(TD|TB|LR|RL|BT)$/.exec(header);
    valid(match);
    return graph(lines, false, match[1]);
  } catch {
    return null;
  }
}

export type Diagram = NonNullable<ReturnType<typeof parseMermaid>>;
