import { createElement as h, type ReactNode } from "react";
import { type Diagram, size } from "./mermaid.ts";

export function renderMermaid(diagram: Diagram) {
  let left = Infinity,
    top = Infinity,
    right = -Infinity,
    bottom = -Infinity;
  const items: ReactNode[] = [];
  function bounds(x: number, y: number, w = 0, height = 0) {
    left = Math.min(left, x - w / 2);
    right = Math.max(right, x + w / 2);
    top = Math.min(top, y - height / 2);
    bottom = Math.max(bottom, y + height / 2);
  }
  function path(d: string, className = "mm-line") {
    items.push(h("path", { d, className }));
  }
  function rect(x: number, y: number, w: number, height: number, className: string, rx = 4) {
    bounds(x, y, w, height);
    items.push(h("rect", { x: x - w / 2, y: y - height / 2, width: w, height, rx, className }));
  }
  function text(x: number, y: number, value: string, bg?: string) {
    if (!value) return;
    const { w, h: height } = size(value);
    bounds(x, y, w, height);
    if (bg) rect(x, y, w, height, bg);
    const lines = value.split("\n");
    items.push(
      h(
        "text",
        null,
        lines.map((line, i) => h("tspan", { key: i, x, y: y + 5 + (i - (lines.length - 1) / 2) * 18 }, line)),
      ),
    );
  }
  function tip(x: number, y: number, dx: number, dy: number, op = ">>") {
    bounds(x, y, 20, 20);
    if (op.endsWith("x")) {
      path(`M${x - 5} ${y - 5}l10 10m0 -10l-10 10`);
      return;
    }
    const a = x - 9 * dx,
      b = y - 9 * dy;
    const d = `M${a - 4 * dy} ${b + 4 * dx}L${x} ${y}L${a + 4 * dy} ${b - 4 * dx}`;
    if (op.endsWith(">>")) path(d + "Z", "mm-tip");
    else path(d);
  }

  if ("nodes" in diagram) {
    for (const { x, y, w, h: height, label } of diagram.frames) {
      rect(x, y, w, height, "mm-frame");
      text(x, y - height / 2 + 14, label, "mm-bg");
    }
    const { horizontal, reverse } = diagram;
    for (const { from: a, to: b, op, back, label } of diagram.edges) {
      let dx = horizontal ? 1 : 0,
        dy = horizontal ? 0 : 1;
      if (reverse) {
        dx *= -1;
        dy *= -1;
      }
      let ex = -dx,
        ey = -dy;
      if (back) {
        dx = horizontal ? 0 : 1;
        dy = horizontal ? 1 : 0;
        ex = a === b ? dy : dx;
        ey = a === b ? dx : dy;
      }
      const x = a.x + (dx * a.w) / 2,
        y = a.y + (dy * a.h) / 2;
      const u = b.x + (ex * b.w) / 2,
        v = b.y + (ey * b.h) / 2;
      const bend = back
        ? 66 + Math.abs((x - u) * dx + (y - v) * dy)
        : Math.abs((u - x) * dx + (v - y) * dy) / 2;
      const p = x + dx * bend,
        q = y + dy * bend,
        r = u + ex * bend,
        s = v + ey * bend;
      // 制御点も含めれば曲線全体が収まる。
      bounds(p, q);
      bounds(r, s);
      path(
        `M${x} ${y}C${p} ${q} ${r} ${s} ${u} ${v}`,
        op.includes(".") ? "mm-line mm-dash" : op === "==>" ? "mm-line mm-bold" : "mm-line",
      );
      if (op.endsWith(">")) tip(u, v, -ex, -ey);
      if (op.startsWith("<")) tip(x, y, -dx, -dy);
      text((x + 3 * p + 3 * r + u) / 8, (y + 3 * q + 3 * s + v) / 8, label, "mm-bg");
    }
    for (const { x, y, w, h: height, label, shape } of diagram.nodes) {
      const a = w / 2,
        b = height / 2,
        l = x - a,
        r = x + a,
        t = y - b;
      bounds(x, y, w, height);
      if (shape === "diamond") path(`M${l} ${y}L${x} ${t}L${r} ${y}L${x} ${y + b}Z`, "mm-node");
      else if (shape === "cylinder") {
        path(`M${l} ${t + 7}a${a} 7 0 0 1 ${w} 0v${height - 14}a${a} 7 0 0 1 -${w} 0Z`, "mm-node");
        path(`M${l} ${t + 7}a${a} 7 0 0 0 ${w} 0`, "mm-detail");
      } else {
        const round = ["circle", "stadium", "start", "end"].includes(shape);
        rect(
          x,
          y,
          w,
          height,
          shape === "start" ? "mm-tip" : "mm-node",
          round ? b : shape === "rounded" ? 10 : 0,
        );
        if (shape === "end") rect(x, y, 12, 12, "mm-tip", 6);
        if (shape === "subroutine") path(`M${l + 7} ${t}v${height}M${r - 7} ${t}v${height}`, "mm-detail");
      }
      text(x, y + (shape === "cylinder" ? 4 : 0), label);
    }
  } else {
    const { people, rows } = diagram;
    const gap = Math.max(
      136,
      ...people.map((p) => size(p.name).w + 40),
      ...rows.map((r) => size(r.label).w + 48),
    );
    const header = Math.max(...people.map((p) => size(p.name).h)) + 16;
    const last = (people.length - 1) * gap;
    let y = header + 48;
    const frames: number[] = [];
    const maxDepth = Math.max(0, ...rows.map((row) => row.depth));
    for (const row of rows) {
      const { op, label, depth } = row;
      const { w, h: height } = size(label);
      const a = row.from * gap,
        b = row.to * gap;
      if (op === "end") {
        const start = frames.pop()!;
        rect(last / 2, (start + y) / 2, last + 2 * gap + 24 * (maxDepth - depth), y - start, "mm-frame");
        y += 16;
        continue;
      }
      y += height / 2;
      if (depth) {
        if (op === "else" || op === "and")
          path(`M${-gap} ${y - height / 2}H${last + gap}`, "mm-line mm-dash");
        else frames.push(y - height / 2 - 6);
        text(-gap + w / 2, y, label, "mm-node");
      } else if (op.startsWith("-")) {
        const line = y + height / 2 + 6;
        const cls = op.startsWith("--") ? "mm-line mm-dash" : "mm-line";
        text(a === b ? a + w / 2 : (a + b) / 2, y, label, "mm-bg");
        if (a === b) {
          path(`M${a} ${line}h40v22h-40`, cls);
          bounds(a + 40, line + 22);
          tip(a, line + 22, -1, 0, op);
          y += 22;
        } else {
          path(`M${a} ${line}H${b}`, cls);
          tip(b, line, Math.sign(b - a), 0, op);
        }
      } else {
        const x = op === "over" ? (a + b) / 2 : a + (op === "left of" ? -1 : 1) * (w / 2 + 12);
        rect(x, y, w + Math.abs(b - a), height, "mm-note");
        text(x, y, label);
      }
      y += height / 2 + 26;
    }
    const content = items.splice(0);
    for (const p of people) {
      const x = p.index * gap;
      bounds(x, y);
      path(`M${x} ${header + 32}V${y}`, "mm-line mm-dash");
      rect(x, 32 + header / 2, size(p.name).w + 16, header, "mm-node", 8);
      text(x, 32 + header / 2, p.name);
      if (p.actor) {
        bounds(x, 0);
        path(`M${x} 10a5 5 0 1 0 0 -10a5 5 0 1 0 0 10v10l-7 9m7 -9l7 9m-16 -14h18`);
      }
    }
    items.push(...content);
  }
  const width = Math.ceil(right - left) + 36,
    height = Math.ceil(bottom - top) + 36;
  return h(
    "svg",
    {
      width,
      height,
      viewBox: [left - 18, top - 18, width, height].join(" "),
      role: "img",
      "aria-label": diagram.kind,
    },
    ...items,
  );
}
