import { type ReactNode, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";

import { Silent } from "./api.ts";
import { checkKey } from "./live.ts";
import type { Tone } from "./state.ts";

/** 押したものが終わるまで待ち、断られたわけを出す。 */
export function useAct() {
  const [busy, setBusy] = useState(false);
  const [say, setSay] = useState("");
  const act = async (work: () => Promise<unknown>) => {
    setBusy(true);
    setSay("");
    try {
      const said = await work();
      if (typeof said === "string") setSay(said);
    } catch (error) {
      const why = (error as Error).message;
      setSay(error instanceof Silent ? `${why}。行われたか分からない。もう一度押すと、同じ操作として送り直す` : why);
      checkKey();
    }
    setBusy(false);
  };
  return { busy, act, said: say && <p className="said" role="status">{say}</p> };
}

export function Pick({ value, from, words, label, onPick, disabled }: {
  value: string; from: string[]; words?: (name: string) => string; label: string; onPick: (value: string) => void; disabled?: boolean;
}) {
  return (
    <select aria-label={label} value={value} disabled={disabled} onChange={(e) => onPick(e.target.value)}>
      {from.map((one) => <option key={one} value={one}>{words ? words(one) : one}</option>)}
    </select>
  );
}

export const Fold = ({ title, open, children }: { title: string; open?: boolean; children: ReactNode }) => (
  <details open={open}><summary>{title}</summary><pre>{children}</pre></details>
);

const SHAPES: Record<Exclude<Tone, "none">, ReactNode> = {
  you: <circle cx="5" cy="5" r="4.5" />,
  stop: <><rect x="1.5" y="1" width="2.6" height="8" /><rect x="6" y="1" width="2.6" height="8" /></>,
  run: <path d="M2 1l7 4-7 4z" />,
};

/** 色だけで伝えないための印。言葉と一緒に使う。 */
export const Mark = ({ tone }: { tone: Tone }) =>
  tone === "none" ? null : <svg className="mark" viewBox="0 0 10 10" aria-hidden="true">{SHAPES[tone]}</svg>;

/** 現在地の欄を、会話の横に並べられる幅。 */
const WIDE = "(min-width: 1100px)";
export const useWide = () => useSyncExternalStore(
  (tell) => {
    const media = matchMedia(WIDE);
    media.addEventListener("change", tell);
    return () => media.removeEventListener("change", tell);
  },
  () => matchMedia(WIDE).matches,
);

/** キーボードを使う広い画面。狭い画面で欄に焦点を移すと、画面のキーボードが出る。 */
export const atDesk = () => matchMedia("(min-width: 720px) and (pointer: fine)").matches;

/**
 * 窓は、開いた所ではなく、画面の枠に置く。隠れた欄の中にあると、窓が見えないまま、画面の全部が押せなくなる。
 * 幅が変わると隠れる欄があるため
 */
export const onFrame = (dialog: ReactNode) => createPortal(dialog, document.body);

/** 後ろを押せなくする窓。Escで閉じる。初めの焦点は `data-first` のもの。 */
export function Dialog({ title, onClose, children }: { title: string; onClose: () => void; children: ReactNode }) {
  const box = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const shown = box.current!;
    shown.showModal();
    shown.querySelector<HTMLElement>("[data-first]")?.focus();
    // 閉じると、焦点は開く前の所に戻る
    return () => shown.close();
  }, []);
  return onFrame(
    <dialog ref={box} aria-label={title} onCancel={(e) => (e.preventDefault(), onClose())}>
      <h2>{title}</h2>
      {children}
    </dialog>,
  );
}
