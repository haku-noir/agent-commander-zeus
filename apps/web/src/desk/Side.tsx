// 右の欄。現在地、この会話を送れる先、CLI、担当と仕事。
import { useEffect, useState } from "react";

import { ask } from "./api.ts";
import { CloseDialog } from "./Dialogs.tsx";
import { useView } from "./live.ts";
import { NotePanel } from "./Note.tsx";
import { Mark } from "./parts.tsx";
import { TalkOps } from "./TalkOps.tsx";
import type { SwitchView, Talk } from "./types.ts";
import { cliWords, providerName, sourceWords, time, unconfirmedWords } from "./words.ts";

export function Side({ talk, onBack }: { talk: Talk; onBack: () => void }) {
  const { server } = useView();
  const [closing, setClosing] = useState(false);
  return (
    <aside className="side" aria-label="現在地と会話の様子">
      <button className="only-narrow" onClick={onBack}>会話へ戻る</button>
      <NotePanel talk={talk} />
      <hr />
      <Reach talk={talk} />
      <h2>CLI</h2>
      <p>{cliWords(talk.link)}{talk.link?.kept && <button onClick={() => setClosing(true)}>閉じる…</button>}</p>
      <h2>担当と仕事</h2>
      <p className="muted">{!server ? "取得できていない" : !server.connected.wmh ? "WMHにつないでいない" : talk.actor ? `担当：${talk.actor.name ?? "名前は取得できない"}` : "担当なし"}</p>
      <TalkOps key={talk.id} talk={talk} />
      {closing && <CloseDialog talk={talk} onClose={() => setClosing(false)} />}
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
  const [again, setAgain] = useState(0);
  useEffect(() => {
    let gone = false;
    setFound({});
    for (const to of list ? list.split(",") : []) {
      const put = (one: Omit<Reached, "at">) => gone || setFound((before) => ({ ...before, [to]: { ...one, at: new Date().toISOString() } }));
      ask<SwitchView>("GET", `/api/v1/threads/${talk.id}/switch?provider=${encodeURIComponent(to)}`).then(
        (view) => put({ view }),
        (error: Error) => put({ failed: error.message }),
      );
    }
    return () => void (gone = true);
  }, [talk.id, talk.provider, talk.answered_at, list, again]);
  if (talk.archived_at) return null;
  return (
    <section aria-label="この会話を送れる先">
      <h2>この会話を送れる先<button className="link" onClick={() => setAgain(again + 1)}>確かめ直す</button></h2>
      <ul>
        <li>今は {providerName(talk.provider)}</li>
        {others.map((to) => <Target key={to} name={providerName(to)} found={found[to]} />)}
      </ul>
    </section>
  );
}

function Target({ name, found }: { name: string; found?: Reached }) {
  if (!found) return <li className="muted">{name}：確かめている</li>;
  const { view, failed, at } = found;
  if (!view) return <li>{name}：確かめられない<div className="x"><span>{failed}</span></div></li>;
  const blocked = view.thread_denied || view.blocked.length > 0;
  return (
    <li>
      {blocked ? <span className="stop"><Mark tone="stop" />{view.thread_denied ? `${name}には送れない` : `${name}には、${view.first_blocked}番から後を送れない`}</span> : `${name}に送れる`}
      {!view.thread_denied && view.sources.slice(0, 1).map((one, n) => <div className="x" key={n}><span>{sourceWords(one)}</span></div>)}
      {view.unconfirmed.map((one) => <div className="x" key={one.product}><span>{unconfirmedWords(one)}</span></div>)}
      <div className="x"><span>{time(at)}に確かめた</span></div>
    </li>
  );
}
