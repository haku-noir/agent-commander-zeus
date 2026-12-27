// 初めの設定の1：データを置く場所を決める。データがまだないので、ほかの画面はない。
import { useState } from "react";

import { Refused, ask, settle } from "../api.ts";
import { useLook } from "../opsParts.tsx";
import { useAct } from "../parts.tsx";

interface Where { ready: boolean; path: string; from?: string; fixed?: boolean }

const FROM: Record<string, string> = {
  argument: "始めるときの指定（--data）", environment: "環境変数 ACZ_DATA", cosmos_file: "cosmos.toml", os: "このOSの決まった場所",
};

/** データができると、サーバーは、同じ番号のままふつうの状態に移る。移り終えるまで待つ */
async function made(): Promise<boolean> {
  for (let tried = 0; tried < 120; tried++) {
    const ready = await ask<Where>("GET", "/api/v1/setup").then((now) => now.ready, () => false);
    if (ready) return true;
    await new Promise((done) => setTimeout(done, 500));
  }
  return false;
}

export function DataPlace() {
  const { found, failed } = useLook<Where>("/api/v1/setup");
  const [typed, setTyped] = useState<string | null>(null);
  /** 同期するフォルダに見える、と断られた場所と、そのわけ */
  const [synced, setSynced] = useState<{ path: string; why: string } | null>(null);
  const { busy, act, said } = useAct();
  if (!found) return <main className="page"><h1>Agent Commander Zeus</h1><p className={failed ? "warn" : "empty"}>{failed ?? "読んでいます。"}</p></main>;
  const path = typed ?? found.path;
  const make = (accept_synced: boolean) => act(async () => {
    setSynced(null);
    try {
      await settle("/api/v1/setup/data", { ...(found.fixed ? {} : { path: path.trim() }), accept_synced });
    } catch (error) {
      if (error instanceof Refused && error.needs.includes("accept_synced")) return setSynced({ path, why: error.message });
      // 返事を聞きそこねても、できていれば進む
      if (!(await ask<Where>("GET", "/api/v1/setup").then((now) => now.ready, () => false))) throw error;
    }
    if (!(await made())) return "作ったが、サーバーがまだ始まらない。少し待って、開き直してください";
    location.reload();
  });
  return (
    <main className="page">
      <h1>初めの設定</h1>
      <h2>データを置く場所</h2>
      <p>会話の記録や設定を、このPCのこの場所に置きます。ほかのPCと同期するフォルダと、Gitのリポジトリの中は避けてください。</p>
      <form className="card" onSubmit={(e) => (e.preventDefault(), void make(false))}>
        {found.fixed ? (
          <p>{found.path}<br /><span className="muted">{FROM[found.from ?? ""]}で決まっています。変えるときは、指定を直して、ACZを始め直してください。</span></p>
        ) : (
          <>
            <input aria-label="データを置く場所" value={path} onChange={(e) => setTyped(e.target.value)} />
            <Folders onPick={setTyped} />
          </>
        )}
        <button className="main" disabled={busy || (!found.fixed && !path.trim())}>ここに作る</button>
        {said}
      </form>
      {synced && synced.path === path && (
        <div className="warn">
          <p>{synced.why}</p>
          <button disabled={busy} onClick={() => make(true)}>承知して、ここに作る</button>
        </div>
      )}
    </main>
  );
}

interface Listed { path: string | null; parent: string | null; choosable: boolean; folders: { name: string; path: string }[]; cut?: boolean }

/** フォルダをたどって選ぶ。場所を打たなくてよいように。選んだ場所の下の `cosmos` を使う */
function Folders({ onPick }: { onPick: (path: string) => void }) {
  const [at, setAt] = useState<string | null>(null);
  const { found, failed } = useLook<Listed>(at ? `/api/v1/folders?path=${encodeURIComponent(at)}` : "/api/v1/folders");
  const into = (path: string | null) => (e: { preventDefault: () => void }) => (e.preventDefault(), setAt(path));
  const within = (path: string) => `${path.replace(/[\\/]+$/, "")}${path.includes("\\") ? "\\" : "/"}cosmos`;
  return (
    <details>
      <summary>フォルダから選ぶ</summary>
      {failed && <p className="warn">{failed}</p>}
      {at && <p><button type="button" onClick={into(found?.parent ?? null)}>上へ</button> {found?.path}</p>}
      {at && found?.path && found.choosable && <button type="button" onClick={() => onPick(within(found.path!))}>この中の cosmos に置く</button>}
      <ul className="inside">
        {found?.folders.map((one) => <li key={one.path}><button type="button" className="link" onClick={into(one.path)}>{one.name}</button></li>)}
      </ul>
      {found?.cut && <p className="muted">多いので、一部だけを出しています。</p>}
    </details>
  );
}
