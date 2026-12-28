// 共通の指示（全体と作業場所ごと）と、会話に渡す「守ること」の分量。
import { useState } from "react";

import { change } from "./api.ts";
import { useView } from "./live.ts";
import { OpDialog, useList, useOp } from "./opsParts.tsx";
import { Pick } from "./parts.tsx";
import { visible } from "./permit.ts";
import type { Server } from "./types.ts";
import { kb, providerName, shownName } from "./words.ts";

interface Shared { workspace: string | null; version: number; text: string; seen: string }
interface All { instructions: Shared[]; unwritten: string }
/** 窓を開いたときに見ていたもの。`workspace` が `null` なら、全体 */
interface Editing { workspace: string | null; name: string; text: string; seen: string; generation: string }

export function Instructions({ server }: { server: Server }) {
  const { places, profiles } = useView();
  // 指示を直した知らせは、役割と同じなので、役割の読み直しに合わせる
  const { found, failed, reload } = useList<All>("/api/v1/instructions", profiles);
  const [editing, setEditing] = useState<Editing | null>(null);
  const targets = [{ workspace: null, name: "全体" }, ...places.map((one) => ({ workspace: one.id, name: visible(one.name) }))];
  return (
    <>
      <h2>共通の指示</h2>
      <p>作業場所の指示がないときは、作業場所を作った元をたどって、いちばん近いものを渡します。直すと、使っている会話でも、次の応答から効きます。</p>
      {failed && <p className="said" role="status">取得できない：{failed}</p>}
      {found && targets.map(({ workspace, name }) => {
        const row = found.instructions.find((one) => one.workspace === workspace);
        const label = `${name}の指示`;
        return (
          <p key={workspace ?? ""} role="group" aria-label={label}>
            {name}：{row?.version ? (row.text ? "書いてある" : "空（元の指示も渡さない）") : "書いていない"}{" "}
            <button onClick={() => setEditing({ workspace, name: label, text: row?.text ?? "", seen: row?.seen ?? found.unwritten, generation: server.generation })}>指示を直す…</button>
          </p>
        );
      })}
      {editing && <Editor was={editing} onClose={() => setEditing(null)} onSaved={reload} />}
      <Size server={server} />
    </>
  );
}

function Editor({ was, onClose, onSaved }: { was: Editing; onClose: () => void; onSaved: () => Promise<void> }) {
  const [text, setText] = useState(was.text);
  const { busy, act, said } = useOp();
  const save = () => act(async () => {
    const { workspace, seen, generation } = was;
    await change("PUT", "/api/v1/instructions", { ...(workspace ? { workspace } : {}), seen, generation, text });
    await onSaved();
    onClose();
  });
  return (
    <OpDialog title={was.name} onClose={onClose} said={said} ok={<button className="main" disabled={busy} onClick={save}>指示を保存する</button>}>
      <textarea aria-label="指示の文" rows={12} className="op-wide" value={text} onChange={(e) => setText(e.target.value)} />
      <p>使っている会話でも、次の応答から効きます。</p>
    </OpDialog>
  );
}

interface Rules { parts: { name: string; title: string; bytes: number; text: string }[]; bytes: number; limit: number }

function Size({ server }: { server: Server }) {
  const { places, profiles } = useView();
  const [to, setTo] = useState({ profile: "", workspace: "", provider: "" });
  const roles = profiles.filter((one) => !one.archived);
  const role = roles.find((one) => one.id === to.profile) ?? roles[0];
  if (!role) return null;
  const provider = to.provider || role.run.provider || server.providers[0];
  const workspace = places.find((one) => one.id === to.workspace)?.id;
  return (
    <details>
      <summary>守ることの分量（共通の指示、役割の指示、使える操作の案内）</summary>
      <p>
        <Pick label="分量を見る役割" value={role.id} from={roles.map((one) => one.id)} words={(id) => visible(roles.find((one) => one.id === id)!.name)} onPick={(profile) => setTo({ ...to, profile })} />
        <Pick label="分量を見る作業場所" value={workspace ?? ""} from={["", ...places.map((one) => one.id)]} words={(id) => shownName(places.find((one) => one.id === id)?.name, "作業場所の指示を除く")} onPick={(value) => setTo({ ...to, workspace: value })} />
        <Pick label="分量を見るプロバイダ" value={provider} from={server.providers} words={providerName} onPick={(value) => setTo({ ...to, provider: value })} />
      </p>
      <Parts path={`/api/v1/rules?${new URLSearchParams({ profile: role.id, provider, ...(workspace ? { workspace } : {}) })}`} />
    </details>
  );
}

function Parts({ path }: { path: string }) {
  const { profiles } = useView();
  const { found, failed } = useList<Rules>(path, profiles);
  if (failed) return <p className="said" role="status">取得できない：{failed}</p>;
  if (!found) return <p className="muted">確かめています。</p>;
  return (
    <>
      <p>渡す分量 {kb(found.bytes)} KB（上限 {kb(found.limit)} KB）</p>
      {found.bytes > found.limit && <p className="warn">上限を超えているので、この組み合わせの会話は、送らずに止まります。</p>}
      {found.parts.map((part) => (
        <details key={part.name + part.title}>
          <summary>{visible(part.title)}　{kb(part.bytes)} KB</summary>
          <pre className="op-quote">{part.text}</pre>
        </details>
      ))}
    </>
  );
}
