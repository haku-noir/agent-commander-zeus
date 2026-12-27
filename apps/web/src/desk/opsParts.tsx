// 会話を変える操作の窓で、共に使う部品。行う前に読み、行う。
import { type ReactNode, useEffect, useState } from "react";

import { Silent, ask } from "./api.ts";
import { checkKey } from "./live.ts";
import { Dialog } from "./parts.tsx";
import "./ops.css";

/** 行う前に見るもの。`reload` で読み直す。 */
export function useLook<T>(path: string) {
  const [read, setRead] = useState<{ found?: T; failed?: string }>({});
  const [again, setAgain] = useState(0);
  useEffect(() => {
    let gone = false;
    setRead({});
    ask<T>("GET", path).then((found) => gone || setRead({ found }), (error: Error) => gone || setRead({ failed: error.message }));
    return () => void (gone = true);
  }, [path, again]);
  return { ...read, reload: () => setAgain(again + 1) };
}

/** 押したものが終わるまで待つ。返事がなければ、同じ操作として続きから行えると出す。 */
export function useOp() {
  const [busy, setBusy] = useState(false);
  const [say, setSay] = useState("");
  const act = async (work: () => Promise<unknown>, refused?: (error: Error) => string | undefined) => {
    setBusy(true);
    setSay("");
    try {
      await work();
    } catch (error) {
      const why = (error as Error).message;
      setSay(error instanceof Silent ? `${why}。もう一度押すと、同じ操作として続きから行う` : (refused?.(error as Error) ?? why));
      checkKey();
    }
    setBusy(false);
  };
  return { busy, act, clear: () => setSay(""), said: say && <p className="said" role="status">{say}</p> };
}

/** 中身が長くても、下の2つのボタンは残る。初めは中身の先頭が見え、焦点は「やめる」。 */
export function OpDialog({ title, onClose, children, said, ok, more }: {
  title: string; onClose: () => void; children: ReactNode; said?: ReactNode; ok?: ReactNode; more?: ReactNode;
}) {
  return (
    <Dialog title={title} onClose={onClose}>
      <div className="op-body">{children}</div>
      {said}
      <div className="foot">
        <button data-first onClick={onClose}>やめる</button>
        {more}
        {ok}
      </div>
    </Dialog>
  );
}

/** 見出しと、その下の並び。ないものは「なし」と書く。 */
export function Part({ title, all }: { title: string; all: ReactNode[] }) {
  const shown = all.filter(Boolean);
  return (
    <section className="op-part">
      <h3>{title}</h3>
      {shown.length ? <ul>{shown.map((one, n) => <li key={n}>{one}</li>)}</ul> : <p className="muted">なし</p>}
    </section>
  );
}
