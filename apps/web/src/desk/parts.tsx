import { type ReactNode, useState } from "react";

import { Silent } from "./api.ts";
import { checkKey } from "./live.ts";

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

export function Pick({ value, from, words, label, onPick }: {
  value: string; from: string[]; words?: (name: string) => string; label: string; onPick: (value: string) => void;
}) {
  return (
    <select aria-label={label} value={value} onChange={(e) => onPick(e.target.value)}>
      {from.map((one) => <option key={one} value={one}>{words ? words(one) : one}</option>)}
    </select>
  );
}

export const Fold = ({ title, children }: { title: string; children: ReactNode }) => (
  <details><summary>{title}</summary><pre>{children}</pre></details>
);
