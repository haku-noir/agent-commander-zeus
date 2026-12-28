// 相手が控えから戻って消えた判断。今の様子を見せてから、送り直すか、送らないかを選ぶ。自動では送り直さない。
import { useEffect, useState } from "react";

import { ask, change } from "./api.ts";
import { type Decision, type Look, PRODUCT_NAMES, type Turn, type Turns, decisionWords, look } from "./inbox.ts";
import { reread } from "./live.ts";
import { openable } from "./given.ts";
import { cannotResend, lookReview, sentLines } from "./missing.ts";
import { useAct } from "./parts.tsx";
import { visible } from "./permit.ts";
import { ProxyView, open, said as saidAt } from "./Proxy.tsx";
import { lookProxy, unreadWhy } from "./proxy.ts";
import { type Item, Shown } from "./Shown.tsx";
import { useArmed } from "./steady.tsx";
import { time } from "./words.ts";

const kindOf = (ref: string) => (/^kbp:proposal\//.test(ref) ? "proposal" : /^wmh:question\//.test(ref) ? "question" : "other");
const row = (ref: string): Turn => ({ kind: "", ref, rev: 0, title: "", since: "" });

/** 対象の今の様子。受入を待つ報告があれば、それも読む */
async function lookNow(ref: string): Promise<Look<Item>> {
  const found = await look(open, row(ref));
  const waiting = found.item?.detail?.report_in_review;
  const report = waiting ? (await open(waiting)).item : null;
  return report ? { ...found, report } : found;
}

export function Missing({ decision, onHandle, onClose }: { decision: Decision; onHandle: () => void; onClose: () => void }) {
  const review = decision.what.startsWith("review.");
  const can = openable(decision.ref);
  const [seen, setSeen] = useState(false);
  const [again, setAgain] = useState(0);
  const [read, setRead] = useState<Look<Item> & { turn?: Turn }>({});
  const armed = useArmed(read);
  const { busy, act, said } = useAct();
  useEffect(() => {
    let gone = false;
    setRead({});
    if (!seen) return;
    const list = async () => (await ask<{ products: Turns[] }>("GET", `/api/v1/inbox?product=${decision.product}`)).products[0];
    const load = review ? lookReview<Item>(list, decision, (turn) => lookProxy(open, saidAt, turn)) : lookNow(decision.ref);
    load.then((found) => gone || setRead(found), (error: Error) => gone || setRead({ failed: error.message }));
    return () => void (gone = true);
  }, [seen, again]);
  const { item } = read;
  const send = (what: "resend" | "drop", body: object) => act(async () => {
    onHandle();
    try {
      await change("POST", `/api/v1/decisions/${decision.op}/${what}`, body);
    } finally {
      // 断られたら、今の様子を読み直して見せる
      setAgain((n) => n + 1);
      await Promise.all([reread.decisions(), reread.inbox()]);
    }
  });
  const loaded = !!item || !!read.gone;
  // 認める判断は、何を記録したかを読めなければ、送り直させない
  const unread = decision.what === "review.confirm" && item?.proxy && unreadWhy(item.proxy.record) !== null;
  const why = loaded ? (unread ? "何を記録したかを取得できないので、送り直せない。" : cannotResend(decision.expect, item ?? null)) : null;
  const name = PRODUCT_NAMES[decision.product];
  if (decision.state !== "missing") {
    return (
      <div className="card turn" role="group" aria-label={`控えから戻った判断 ${decision.ref}`}>
        <p className="muted">{visible(decision.ref)}</p>
        <p role="status">{decisionWords(decision)}</p>
        {decision.warnings?.map((one, n) => <p className="warn" key={n}>{visible(one.message)}{one.next && `　直す操作：${visible(one.next)}`}</p>)}
        <button onClick={onClose}>閉じる</button>
      </div>
    );
  }
  return (
    <div className="card turn" role="group" aria-label={`控えから戻った判断 ${decision.ref}`}>
      <p className="head"><span className="tag">控えから戻った</span>{time(decision.at)}に送った判断</p>
      <p className="warn">{decisionWords(decision)}</p>
      <p className="muted">{visible(decision.ref)}</p>
      {!!sentLines(decision.input).length && <><p className="muted">送った中身</p><ul>{sentLines(decision.input).map((one) => <li key={one}>{visible(one)}</li>)}</ul></>}
      {!can && <p className="muted">この判断は、この画面からは送り直せない。</p>}
      {can && !seen && <button onClick={() => setSeen(true)}>今の様子を見る</button>}
      {seen && (
        <div className="opened">
          {!loaded && !read.failed && <p className="muted">読んでいる。</p>}
          {read.failed && <p className="warn">{name}を取得できないので、送り直せない：{read.failed} <button onClick={() => setAgain(again + 1)}>もう一度読む</button></p>}
          {read.gone && <p className="warn">{review ? "この記録は、今の「あなたの番」にない。" : "この対象は、もうない。"}</p>}
          {item && <><p className="muted">今の様子</p>{item.proxy ? <ProxyView turn={read.turn!} proxy={item.proxy} /> : <Shown kind={read.report ? "task_review" : kindOf(decision.ref)} item={item} report={read.report} />}</>}
          {why && <p className="warn">{why}</p>}
          {item && !why && <p><button className="main" disabled={!armed || busy} onClick={() => send("resend", { position: read.position ?? null, expect: decision.expect === null || decision.expect === undefined ? undefined : item.rev })}>同じ中身で送り直す</button></p>}
        </div>
      )}
      {(!can || loaded) && (
        <p>
          <button disabled={!armed || busy} onClick={() => send("drop", {})}>送らない</button>
          <span className="muted">　この判断は、送り直せなくなります。</span>
        </p>
      )}
      {said}
    </div>
  );
}
