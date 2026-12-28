// WMHとKBPの対象を、読むだけで開く小さな窓。
import { useEffect, useState } from "react";

import { ask } from "./api.ts";
import type { Opened } from "./inbox.ts";
import { Dialog } from "./parts.tsx";
import { type Item, Shown } from "./Shown.tsx";

/** 参照の種類ごとの作り。ないものは、項目を並べる */
const kindOf = (ref: string) => (/^kbp:proposal\//.test(ref) ? "proposal" : /^wmh:question\//.test(ref) ? "question" : "other");

/** 参照の横に置く。WMHとKBPの対象なら、押すと小さな窓で中身を見る */
export function PeekButton({ of }: { of: string | null }) {
  const [shown, setShown] = useState(false);
  if (!of) return null;
  return (
    <>
      <button className="link" aria-label={`${of} の中身を見る`} onClick={() => setShown(true)}>中身</button>
      {shown && <Peek of={of} onClose={() => setShown(false)} />}
    </>
  );
}

export function Peek({ of, onClose }: { of: string; onClose: () => void }) {
  const [read, setRead] = useState<Partial<Opened<Item>> & { failed?: string }>({});
  useEffect(() => {
    let gone = false;
    ask<Opened<Item>>("GET", `/api/v1/outside?ref=${encodeURIComponent(of)}`).then(
      (told) => gone || setRead(told),
      (error: Error) => gone || setRead({ failed: error.message }),
    );
    return () => void (gone = true);
  }, [of]);
  const failed = read.failed ?? (read.state && read.state !== "read" ? read.why ?? "つないでいない" : null);
  return (
    <Dialog title="対象の中身" onClose={onClose}>
      <div className="opened">
        <p className="muted">{of}</p>
        {!read.state && !failed && <p className="muted">読んでいる。</p>}
        {failed && <p className="warn">取得できない：{failed}</p>}
        {read.state === "read" && !read.item && <p className="warn">この対象は、もうない。</p>}
        {read.item && <Shown kind={kindOf(of)} item={read.item} />}
      </div>
      <button data-first onClick={onClose}>閉じる</button>
    </Dialog>
  );
}
