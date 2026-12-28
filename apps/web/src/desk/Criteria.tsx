// 目標の達成の条件と、その根拠。題も本文も、信用しない文字。
import { useEffect, useState } from "react";

import { ask } from "./api.ts";
import type { Opened } from "./inbox.ts";
import { PeekButton } from "./Peek.tsx";
import { visible } from "./permit.ts";

export interface Criterion {
  id: string; text: string | null; result: string | null; note: string | null; evidence?: string[]; requires?: string[];
  /** 代理で評価したときだけ */
  proxy?: string | null; recorded_by?: string | null;
}
export const RESULTS: Record<string, string> = { met: "満たした", unmet: "満たしていない", unknown: "分からない", succeeded: "成功", failed: "失敗" };
const PROXIES: Record<string, string> = { unreviewed: "本人は、まだ確かめていない", confirmed: "本人が認めた", rejected: "本人が取り消した" };

/** この画面で開ける参照なら、読むときの形。箇所（`#…`）は外す */
const openable = (ref: string) => (/^(wmh:(goal|question|task|report|run|artifact|doc|project|actor)|kbp:(proposal|knowledge|entry))\//.test(ref) ? ref.split("#")[0] : null);

/** 参照の対象の題。読めるまでと、読めないときは、そう示す言葉を返す */
function useTitle(of: string) {
  const [read, setRead] = useState<{ title?: string; why?: string }>({ why: "読んでいる" });
  useEffect(() => {
    let gone = false;
    ask<Opened<{ title: string }>>("GET", `/api/v1/outside?ref=${encodeURIComponent(of)}`).then(
      (told) => gone || setRead(told.state !== "read" ? { why: "取得できない" } : told.item ? { title: told.item.title } : { why: "もうない" }),
      () => gone || setRead({ why: "取得できない" }),
    );
    return () => void (gone = true);
  }, [of]);
  return read;
}

export function Titled({ of }: { of: string }) {
  const { title, why } = useTitle(of);
  // 題がなければ、どれのことかが参照で分かるようにする
  return <>{title !== undefined ? visible(title) : <>{why}　<span className="muted">{visible(of)}</span></>}　<PeekButton of={of} /></>;
}

const Refs = ({ label, of }: { label: string; of: string[] }) => (
  <>
    <p className="muted">{label}</p>
    <ul>
      {of.map((one) => {
        const read = openable(one);
        return <li key={one}>{read ? <Titled of={read} /> : <>{visible(one)}（この画面では開けない）</>}</li>;
      })}
    </ul>
  </>
);

/** 担当の名前。取れなければ参照のまま */
function Actor({ of }: { of: string }) {
  const { title } = useTitle(of);
  return <>{visible(title ?? of)}</>;
}

function Grounds({ of }: { of: Criterion }) {
  const evidence = of.evidence ?? [];
  const goals = of.requires ?? [];
  return (
    <>
      {!!evidence.length && <Refs label="根拠：" of={evidence} />}
      {/* 子の目標がある条件は、根拠を付けずに満たせる */}
      {!!goals.length && <Refs label={of.result === "met" && !evidence.length ? "子の目標で満たした（根拠は付いていない）：" : "必要な子の目標："} of={goals} />}
      {!evidence.length && !goals.length && !!of.result && <p className="muted">根拠は付いていない。</p>}
    </>
  );
}

export const Criteria = ({ of }: { of: Criterion[] }) => (
  <ul>
    {of.map((one) => (
      <li key={one.id}>
        {visible(one.text ?? "（本文なし）")}　<b>{one.result ? RESULTS[one.result] ?? one.result : "まだ評価していない"}</b>{one.note && `　${visible(one.note)}`}
        {one.proxy && (
          <p className="warn">
            代理の評価（{PROXIES[one.proxy] ?? visible(one.proxy)}）。記録した人：
            {one.recorded_by?.startsWith("wmh:actor/") ? <Actor of={one.recorded_by} /> : visible(one.recorded_by?.replace(/^name:/, "") ?? "分からない")}
          </p>
        )}
        <Grounds of={one} />
      </li>
    ))}
  </ul>
);
