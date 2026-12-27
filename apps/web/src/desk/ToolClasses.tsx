// MCPの道具の分類。「読むだけ」にすると尋ねずに通るので、窓を開いて、確かめられないことを示してから決める。
import { useState } from "react";

import { change } from "./api.ts";
import { OpDialog, useList, useOp } from "./opsParts.tsx";

const AT = "/api/v1/tool-classes";

type Class = "read" | "external";
interface Tool { tool: string; server: string; name: string; class: Class | null }

const WORDS: Record<Class, string> = { read: "読むだけ", external: "外へ書く・課金がある" };
const called = (tool: Tool) => `${tool.server} の ${tool.name}`;
const decide = (tool: Tool, to: Class) => change("PUT", AT, { tool: tool.tool, class: to, seen: tool.class });

export function ToolClasses() {
  const { found, failed, reload } = useList<{ tools: Tool[] }>(AT);
  const { busy, act, said } = useOp();
  const [asked, setAsked] = useState<Tool | null>(null);
  return (
    <>
      <h2>道具の分類</h2>
      <p>分類していないMCPの道具と、「{WORDS.external}」にした道具は、毎回尋ねます。「{WORDS.read}」にした道具は、承認モードに従います（「すべて確認」のほかは、尋ねません）。</p>
      {failed && <p className="said" role="status">取得できない：{failed}</p>}
      {said}
      {found?.tools.length === 0 && <p className="muted">MCPの道具の許可を尋ねたことは、まだありません。</p>}
      {found?.tools.map((one) => (
        <div className="card" key={one.tool} role="group" aria-label={called(one)}>
          <b>{called(one)}</b>
          <p className="muted">{one.class ? WORDS[one.class] : "まだ分類していない"}</p>
          {one.class !== "read" && <button onClick={() => setAsked(one)}>{WORDS.read}にする…</button>}
          {one.class !== "external" && <button disabled={busy} onClick={() => act(async () => (await decide(one, "external"), reload()))}>{WORDS.external}にする</button>}
        </div>
      ))}
      {asked && <ReadDialog tool={asked} onClose={() => (setAsked(null), reload())} />}
    </>
  );
}

function ReadDialog({ tool, onClose }: { tool: Tool; onClose: () => void }) {
  const { busy, act, said } = useOp();
  const save = () => act(async () => {
    await decide(tool, "read");
    onClose();
  });
  return (
    <OpDialog title="読むだけの道具にする" onClose={onClose} said={said}
      ok={<button className="main" disabled={busy} onClick={save}>{WORDS.read}にする</button>}>
      <p>「{called(tool)}」は、これから、承認モードが「すべて確認」でなければ、尋ねずに通ります。どの会話でも同じです。</p>
      <p className="bad">この道具が外へ送らないことは、ACZには確かめられない。</p>
    </OpDialog>
  );
}
