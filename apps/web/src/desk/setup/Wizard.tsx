// 初めの設定の2〜7。作業場所が一つもなければ、ほかの画面の前に出す。「あとで」は、このブラウザだけが覚える。
// どこまで済んだかは、印を残さず、今の様子で見る。
import { useEffect, useState } from "react";

import { ApprovalMode } from "../ApprovalMode.tsx";
import { ask } from "../api.ts";
import { useView } from "../live.ts";
import { Places } from "../Places.tsx";
import { Products } from "../Products.tsx";
import { type Found, productsDone } from "../products.ts";
import { Profiles } from "../Profiles.tsx";
import { Providers } from "./Providers.tsx";

const LATER = "acz.setup.later";

/** 出すかは、作業場所を初めて読んだときに決める。登録しても、自分で閉じるまでは残す */
export function useWizard() {
  const { phase, placed, places } = useView();
  const [open, setOpen] = useState<boolean | null>(null);
  useEffect(() => {
    if (phase === "open" && placed && open === null) setOpen(places.length === 0 && localStorage.getItem(LATER) === null);
  }, [phase, placed, places, open]);
  const close = (later: boolean) => {
    if (later) localStorage.setItem(LATER, "1");
    setOpen(false);
  };
  return { open: open === true, close };
}

const STEPS = ["WMHとKBP", "プロバイダ", "役割と承認モード", "作業場所"];

export function Wizard({ onClose }: { onClose: (later: boolean) => void }) {
  const { server, places, joined } = useView();
  const [at, setAt] = useState<number | null>(null);
  useEffect(() => {
    // 続きは、済んでいないところから
    void ask<Found>("GET", "/api/v1/products").then((found) => productsDone(found), () => false)
      .then((done) => setAt((now) => now ?? (done ? 1 : 0)));
  }, []);
  if (at === null || !server) return <p className="empty">初めの設定を読んでいます。</p>;
  const last = at === STEPS.length - 1;
  return (
    <main className="page">
      <h1>初めの設定</h1>
      <p className={joined ? "muted" : "warn"} role="status">{joined ? "つながっている" : "つながりが切れた。つなぎ直している"}</p>
      <ol className="steps" aria-label="順">
        {STEPS.map((name, n) => <li key={name} aria-current={n === at ? "step" : undefined}><button className="link" onClick={() => setAt(n)}>{n + 1}. {name}</button></li>)}
      </ol>
      {at === 0 && <Products />}
      {at === 1 && <Providers />}
      {at === 2 && (
        <>
          <h2>承認モード</h2>
          <p className="muted">エージェントの操作の、どこまでを確かめるかを決めます。あとから設定の画面で変えられます。</p>
          <ApprovalMode server={server} />
          <Profiles server={server} />
        </>
      )}
      {at === 3 && (
        <>
          <h2>作業場所</h2>
          <p className="muted">エージェントに作業させるフォルダを、一つ登録します。Gitで管理していれば、公開の区分とpushの方針も選びます。</p>
          <Places />
        </>
      )}
      <p>
        {at > 0 && <button onClick={() => setAt(at - 1)}>戻る</button>}
        {last
          ? <button className="main" disabled={places.length === 0} onClick={() => onClose(false)}>終わる</button>
          : <button className="main" onClick={() => setAt(at + 1)}>次へ</button>}
        <button className="link" onClick={() => onClose(true)}>あとで</button>
      </p>
    </main>
  );
}
