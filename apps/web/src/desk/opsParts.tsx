// 会話を変える操作の窓で、共に使う部品。行う前に読み、行う。
import { type ReactNode, useEffect, useState, useSyncExternalStore } from "react";

import { Silent, ask } from "./api.ts";
import { checkKey, useView } from "./live.ts";
import { Dialog } from "./parts.tsx";
import "./ops.css";

/** 開いている操作の窓。欄や応答が描き直されても、幅が変わっても残るように、画面の枠の側で持つ */
export type Asked = { thread: string } & (
  | { what: "continue" | "replace" | "archive" | "erase" | "close" | "value" }
  /** `made` は、担当を移した直後。`next` は、移した先（知らせが届く前にも分かるように渡す） */
  | { what: "carry" | "made"; next?: string }
  | { what: "rewind" | "fork"; turn: number }
  | { what: "resume"; reason: string; peer: string | null }
  /** 続きのある会話で、書いた入力を送る前。`go` は、入力欄の送る操作 */
  | { what: "send"; text: string; files: string[]; now: boolean; go: () => void }
);

let asked: Asked | null = null;
const watching = new Set<() => void>();
export const openOp = (next: Asked | null) => {
  asked = next;
  watching.forEach((tell) => tell());
};
export const useAsked = () => useSyncExternalStore(
  (tell) => {
    watching.add(tell);
    return () => void watching.delete(tell);
  },
  () => asked,
);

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

/** 設定の一覧。ほかの画面で変えると、設定の知らせで `server` が読み直されるので、そこで読み直す。読む間も、前の中身を出す。
 * ほかの知らせで変わるものは、`also` に、その知らせで読み直す値を渡す */
export function useList<T>(path: string, also?: unknown) {
  const { server } = useView();
  const [read, setRead] = useState<{ found?: T; failed?: string }>({});
  const load = (gone: () => boolean) => ask<T>("GET", path).then(
    (found) => void (gone() || setRead({ found })),
    (error: Error) => void (gone() || setRead((last) => ({ found: last.found, failed: error.message }))),
  );
  useEffect(() => {
    let gone = false;
    void load(() => gone);
    return () => void (gone = true);
  }, [path, server, also]);
  /** 待つと、読み直した中身が出てから戻る */
  return { ...read, reload: () => load(() => false) };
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
export function OpDialog({ title, onClose, children, said, ok, more, cancel = "やめる" }: {
  title: string; onClose: () => void; children: ReactNode; said?: ReactNode; ok?: ReactNode; more?: ReactNode; cancel?: string;
}) {
  return (
    <Dialog title={title} onClose={onClose}>
      <div className="op-body">{children}</div>
      {said}
      <div className="foot">
        <button data-first onClick={onClose}>{cancel}</button>
        {more}
        {ok}
      </div>
    </Dialog>
  );
}

/** 緩める前や、取り消せない操作の前の確かめ。行えたら閉じる */
export function Confirm({ title, ok, onOk, onClose, children }: {
  title: string; ok: string; onOk: () => Promise<unknown>; onClose: () => void; children: ReactNode;
}) {
  const { busy, act, said } = useOp();
  const run = () => act(async () => {
    await onOk();
    onClose();
  });
  return (
    <OpDialog title={title} onClose={onClose} said={said} ok={<button className="main" disabled={busy} onClick={run}>{ok}</button>}>
      {children}
    </OpDialog>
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
