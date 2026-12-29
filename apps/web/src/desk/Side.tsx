// 右の欄。現在地、この会話を送れる先、CLI、担当と仕事。
import { useEffect, useState } from "react";

import { ask } from "./api.ts";
import { useView } from "./live.ts";
import { NotePanel } from "./Note.tsx";
import { openOp } from "./opsParts.tsx";
import { Mark } from "./parts.tsx";
import { actorWords } from "./requests.ts";
import { showRequests } from "./Requests.tsx";
import { TalkOps } from "./TalkOps.tsx";
import type { SwitchView, Talk } from "./types.ts";
import { cliWords, providerName, sourceWords, time, unconfirmedWords } from "./words.ts";

export function Side({ talk, onBack }: { talk: Talk; onBack: () => void }) {
  const { server } = useView();
  return (
    <aside className="side" aria-label="現在地と会話の様子">
      <button className="only-narrow" onClick={onBack}>会話へ戻る</button>
      <NotePanel talk={talk} />
      <hr />
      <Reach talk={talk} />
      <h2>CLI</h2>
      <p>{cliWords(talk.link)}{talk.link?.kept && <button onClick={() => openOp({ thread: talk.id, what: "close" })}>閉じる…</button>}</p>
      <h2>担当と仕事</h2>
      <p className="muted">{!server ? "取得できていない" : actorWords(talk, !!server.connected.wmh) ?? "WMHにつないでいない"}<button className="link" onClick={() => showRequests(talk.id)}>依頼を見る</button></p>
      <TalkOps key={talk.id} talk={talk} />
    </aside>
  );
}

type Reached = { view?: SwitchView; failed?: string; at: string };

/** ほかのプロバイダに、この会話を送れるか。確かめるだけで、替えない。 */
function Reach({ talk }: { talk: Talk }) {
  const { server } = useView();
  const others = (server?.providers ?? []).filter((one) => one !== talk.provider);
  const list = others.join(",");
  const [found, setFound] = useState<Record<string, Reached>>({});
  // 何を見ているか。「確かめ直す」は、今見ているものの分だけ、製品に尋ねる
  const seeing = `${talk.id} ${talk.provider} ${talk.answered_at} ${list}`;
  const [asked, setAsked] = useState({ seeing: "", times: 0 });
  useEffect(() => {
    const stop = new AbortController();
    const kept = asked.seeing !== seeing;
    setFound({});
    for (const to of list ? list.split(",") : []) {
      const put = (one: Omit<Reached, "at">) => stop.signal.aborted || setFound((before) => ({ ...before, [to]: { ...one, at: new Date().toISOString() } }));
      const query = `provider=${encodeURIComponent(to)}${kept ? "&remembered=true" : ""}`;
      ask<SwitchView>("GET", `/api/v1/threads/${talk.id}/switch?${query}`, undefined, stop.signal).then(
        (view) => put({ view }),
        (error: Error) => put({ failed: error.message }),
      );
    }
    return () => stop.abort();
  }, [seeing, asked]);
  if (talk.archived_at) return null;
  return (
    <section aria-label="この会話を送れる先">
      <h2>この会話を送れる先<button className="link" onClick={() => setAsked({ seeing, times: asked.times + 1 })}>確かめ直す</button></h2>
      <ul>
        <li>今は {providerName(talk.provider)}</li>
        {others.map((to) => <Target key={to} name={providerName(to)} found={found[to]} />)}
      </ul>
    </section>
  );
}

/** 覚えている値で答えたものは、ほかの製品の値を確かめた時刻を示す。 */
function when({ remembered }: SwitchView, at: string): string {
  if (!remembered?.count) return `${time(at)}に確かめた`;
  if (!remembered.oldest) return "WMHとKBPの値を確かめた時刻は、分からない";
  return `WMHとKBPの値は、${time(remembered.oldest)}に確かめたもの`;
}

function Target({ name, found }: { name: string; found?: Reached }) {
  if (!found) return <li className="muted">{name}：確かめている</li>;
  const { view, failed, at } = found;
  if (!view) return <li>{name}：確かめられない<div className="x"><span>{failed}</span></div></li>;
  if (view.pending) return <span>公開範囲を確認中</span>;
  const blocked = view.thread_denied || view.blocked.length > 0;
  return (
    <li>
      {blocked ? <span className="stop"><Mark tone="stop" />{view.thread_denied ? `${name}には送れない` : `${name}には、${view.first_blocked}番から後を送れない`}</span> : `${name}に送れる`}
      {!view.thread_denied && view.sources.slice(0, 1).map((one, n) => <div className="x" key={n}><span>{sourceWords(one)}</span></div>)}
      {view.unconfirmed.map((one) => <div className="x" key={one.product}><span>{unconfirmedWords(one)}</span></div>)}
      <div className="x"><span>{when(view, at)}</span></div>
    </li>
  );
}
