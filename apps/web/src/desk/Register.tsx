// 作業場所の登録。一覧や画面の状態を使わないので、ほかの画面にも置ける。
import { useState } from "react";

import { change } from "./api.ts";
import { OpDialog, useLook } from "./opsParts.tsx";
import { useAct } from "./parts.tsx";
import type { Done } from "./types.ts";

interface Folder { name: string; path: string; link: boolean; choosable: boolean; why: string | null }
interface Shown { path: string | null; parent: string | null; choosable: boolean; why: string | null; folders: Folder[]; cut: boolean }

const WHY: Record<string, string> = {
  products: "3製品のデータと設定の場所は選べない", network: "ネットワークの場所は開かない", unreadable: "読めない", name: "点か空白で終わる名前は選べない",
};

/** フォルダの名前だけの一覧をたどって、一つ選ぶ */
function Folders({ onPick, onClose }: { onPick: (path: string) => void; onClose: () => void }) {
  const [at, setAt] = useState<string | null>(null);
  const { found, failed, reload } = useLook<Shown>(at === null ? "/api/v1/folders" : `/api/v1/folders?path=${encodeURIComponent(at)}`);
  const here = found?.path ?? null;
  return (
    <OpDialog title="フォルダを選ぶ" onClose={onClose}
      ok={<button className="main" disabled={!found?.choosable || here === null} onClick={() => onPick(here!)}>このフォルダにする</button>}>
      {failed && <p className="warn">フォルダの一覧を取得できない：{failed}<button onClick={reload}>もう一度読む</button></p>}
      {!failed && !found && <p className="muted">読んでいる。</p>}
      {found && (
        <>
          <p>{here ?? "たどり始める所"}{found.why && <span className="muted">　{WHY[found.why]}</span>}</p>
          {at !== null && <p><button onClick={() => setAt(found.parent)}>上へ</button></p>}
          <ul className="folders">
            {found.folders.map((one) => (
              <li key={one.path}>
                <button disabled={!one.choosable} onClick={() => setAt(one.path)}>{one.name}</button>
                <span className="muted">{one.link && "　リンク"}{one.why && `　${WHY[one.why]}`}</span>
              </li>
            ))}
          </ul>
          {found.cut && <p className="warn">多すぎるので、途中まで出している。場所は、書いても登録できる。</p>}
        </>
      )}
    </OpDialog>
  );
}

export function Register({ onDone }: { onDone?: (workspace: string) => void }) {
  const [to, setTo] = useState({ path: "", name: "" });
  const [picking, setPicking] = useState(false);
  const { busy, act, said } = useAct();
  const add = () => act(async () => {
    const done = await change<Done>("POST", "/api/v1/workspaces", { path: to.path.trim(), name: to.name });
    setTo({ path: "", name: "" });
    onDone?.(done.items[0].ref.split("/").pop()!);
  });
  // 窓は欄の外に置く。中に置くと、窓のボタンで欄が送られる
  return (
    <>
      <form className="card" aria-label="作業場所の登録" onSubmit={(e) => (e.preventDefault(), void add())}>
        <input aria-label="フォルダの場所" placeholder="フォルダの、絶対の場所" value={to.path} onChange={(e) => setTo({ ...to, path: e.target.value })} />
        <input aria-label="名前" placeholder="名前（なければフォルダの名前）" value={to.name} onChange={(e) => setTo({ ...to, name: e.target.value })} />
        <button type="button" onClick={() => setPicking(true)}>フォルダから選ぶ…</button>
        <button disabled={busy || !to.path.trim()}>作業場所を登録する</button>
        {said}
      </form>
      {picking && <Folders onClose={() => setPicking(false)} onPick={(path) => (setTo((last) => ({ ...last, path })), setPicking(false))} />}
    </>
  );
}
