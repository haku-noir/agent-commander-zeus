// 「あなたの番」のページ。利用者が決めるものを、組ごとに、古い順に並べる。
import { useEffect, useState } from "react";

import { ask, change } from "./api.ts";
import type { Choose } from "./Holds.tsx";
import { PRODUCTS, nothingOutside } from "./inbox.ts";
import { missingFor } from "./missing.ts";
import { go, pick, useView } from "./live.ts";
import { Outside } from "./Outside.tsx";
import { useAct } from "./parts.tsx";
import { EndedPushes, Grants, Permit } from "./Permits.tsx";
import { Lingering, useSteady } from "./steady.tsx";
import { type Action, banner } from "./state.ts";
import type { Approval, Hold, Talk, Turn } from "./types.ts";
import { clock, nameOf, time, whyWords } from "./words.ts";
import { approvalGroups, talkGroups, unsure } from "./yours.ts";
import "./yours.css";

/** 会話を開いたときに出す窓。会話の画面は開くまでないので、ここに置いて渡す。 */
let wanted: { talk: string; dialog: Choose } | null = null;

export function takeWanted(talk: string): Choose | null {
  const found = wanted?.talk === talk ? wanted.dialog : null;
  wanted = null;
  return found;
}

function open(talk: string, dialog?: Choose) {
  wanted = dialog ? { talk, dialog } : null;
  pick(talk);
  go("talks");
}

export function Yours() {
  const { talks, approvals, server, inbox, decided } = useView();
  const box = useSteady();
  const resume = useResumable();
  // 指している間は、済んだ行を消さない
  const [held, setHeld] = useState(false);
  const asked = approvalGroups(approvals);
  const told = talkGroups(talks);
  const rows = (list: Approval[]) => list.map((one) => ({ key: one.id, item: one }));
  const approval = (one: Approval) => (
    <Permit permit={approvals.find((now) => now.id === one.id) ?? one} head={<Head talk={one.thread} at={one.created_at} />} />
  );
  const empty = !!server && nothingOutside(inbox, server.connected) && !PRODUCTS.some((product) => server.connected[product] && missingFor(decided, product).length) && !resume.cut.length && !Object.values(asked).some((list) => list.length) && !Object.values(told).some((list) => list.length);
  return (
    <div ref={box} onPointerEnter={() => setHeld(true)} onPointerLeave={() => setHeld(false)}>
      <section className="page">
        <Grants />
        {empty && <p className="empty">今、決めることはありません。</p>}
        <Lingering title="実行の許可" held={held} of={rows(asked.permits)}>{approval}</Lingering>
        <Lingering title="エージェントからの問い" held={held} of={rows(asked.asks)}>{approval}</Lingering>
        <Outside held={held} />
        <Lingering title="pushの確認" held={held} of={rows(asked.pushes)}>{approval}</Lingering>
        <Lingering title="届いたか分からないもの" held={held} of={told.unknown.map((talk) => ({ key: talk.id, item: talk }))}>
          {(talk, gone) => (gone ? <Done talk={talk.id} /> : <Unsure talk={talks.find((one) => one.id === talk.id) ?? talk} />)}
        </Lingering>
        <Lingering title="送ってよいかの確認" held={held} of={told.confirm.map((talk) => ({ key: talk.id, item: talk }))}>
          {(talk, gone) => (gone ? <Done talk={talk.id} /> : <SendCheck talk={talks.find((one) => one.id === talk.id) ?? talk} />)}
        </Lingering>
        <Lingering title="ほかに止まっている会話" held={held} of={told.stops.map((one) => ({ key: `${one.talk.id} ${one.hold.reason}`, item: one }))}>
          {(one, gone) => (gone ? <Done talk={one.talk.id} /> : <Stop talk={one.talk} hold={one.hold} />)}
        </Lingering>
        <Resume {...resume} />
        <EndedPushes />
      </section>
    </div>
  );
}

function Head({ talk, at }: { talk: string; at?: string | null }) {
  const { talks } = useView();
  return (
    <p className="head">
      <button className="link" onClick={() => open(talk)}>{nameOf(talks.find((one) => one.id === talk))}</button>
      {at && <span className="muted">{clock(at)}から</span>}
    </p>
  );
}

function Done({ talk }: { talk: string }) {
  return <div className="card"><Head talk={talk} /><p className="said">対応した。</p></div>;
}

/** 開いていない会話の、終わりの方の応答。会話が変われば読み直す。 */
function useTurns(talk: Talk): Turn[] | null {
  const [turns, setTurns] = useState<Turn[] | null>(null);
  useEffect(() => {
    let gone = false;
    void ask<{ turns: Turn[] }>("GET", `/api/v1/threads/${talk.id}/turns`).then(
      (read) => gone || setTurns(read.turns),
      () => gone || setTurns(null),
    );
    return () => void (gone = true);
  }, [talk.id, talk.rev, talk.unknown, talk.waiting, talk.last_at]);
  return turns;
}

function Unsure({ talk }: { talk: Talk }) {
  const turns = useTurns(talk);
  const { busy, act, said } = useAct();
  return (
    <div className="card permit">
      <Head talk={talk.id} />
      {!turns && <p className="muted">読んでいる。</p>}
      {turns && unsure(turns).map(({ turn, input, what, inputs }) => {
        const settle = (resend: boolean) => () => act(() => change("POST", `/api/v1/threads/${talk.id}/resolve`, { turn, input, resend }));
        return (
          <div key={`${turn} ${input}`}>
            <p>{turn}番の{what}が、CLIに届いたかを確かめられない。</p>
            {inputs.map((one) => <pre className="quote" key={one.id}>{one.body}</pre>)}
            <button disabled={busy} onClick={settle(true)}>もう一度送る（届いていれば二度になる）</button>
            <button disabled={busy} onClick={settle(false)}>届いたものとする</button>
          </div>
        );
      })}
      {said}
    </div>
  );
}

/** 止めている理由の次の手。窓が要るものは、会話を開いて出す。 */
function Actions({ talk, actions, run }: { talk: string; actions: Action[]; run: (work: () => Promise<unknown>) => unknown }) {
  const does = (action: Action) => {
    if (action.do === "release") return void run(() => change("POST", `/api/v1/threads/${talk}/release`, { reason: action.reason, peer: action.peer }));
    if (action.do === "workspaces") return go("places");
    open(talk, action.do === "actor" ? "actor" : { to: action.to });
  };
  return <>{actions.map((action) => <button key={action.label} onClick={() => does(action)}>{action.label}</button>)}</>;
}

function SendCheck({ talk }: { talk: Talk }) {
  const { notices } = useView();
  const turns = useTurns(talk);
  const { busy, act, said } = useAct();
  const hold = talk.holds.find((one) => one.reason === "confirm_send");
  if (!hold) return null;
  const told = notices.find((one) => one.thread === talk.id && one.kind === "confirm_send");
  const { title, detail, actions } = banner(talk, hold, (when) => clock(when), told?.body);
  const letters = (turns ?? []).filter((turn) => turn.state === "waiting").flatMap((turn) => turn.inputs.filter((one) => one.from_thread && !one.withdrawn));
  return (
    <div className="card permit">
      <Head talk={talk.id} at={told?.at} />
      <p><b>{title}</b></p>
      <p>{detail}</p>
      <Actions talk={talk.id} actions={actions} run={act} />
      {letters.map((one) => (
        <div key={one.id}>
          <pre className="quote">{one.body}</pre>
          <button disabled={busy} onClick={() => act(() => change("POST", `/api/v1/threads/${talk.id}/inputs/${one.id}/withhold`, {}))}>送らずに、届けられなかったと知らせる</button>
        </div>
      ))}
      {said}
    </div>
  );
}

function Stop({ talk, hold }: { talk: Talk; hold: Hold }) {
  const { act, said } = useAct();
  const { title, detail, actions } = banner(talk, hold, (when) => time(when));
  return (
    <div className="card permit">
      <Head talk={talk.id} />
      <p><b>{title}</b></p>
      <p>{detail}</p>
      <Actions talk={talk.id} actions={actions} run={act} />
      {said}
    </div>
  );
}

interface Cut { thread: string; turn: number; why: string; at: string }

/** まとめて再開できる会話。会話の様子が変われば読み直す。 */
function useResumable() {
  const { talks } = useView();
  const [cut, setCut] = useState<Cut[]>([]);
  const read = () => ask<{ threads: Cut[] }>("GET", "/api/v1/resume").then((found) => setCut(found.threads), () => setCut([]));
  useEffect(() => void read(), [talks]);
  return { cut, read };
}

/** 中断した会話を、まとめて再開する。 */
function Resume({ cut, read }: ReturnType<typeof useResumable>) {
  const { talks } = useView();
  const [left, setLeft] = useState<string[]>([]);
  const { busy, act, said } = useAct();
  const chosen = cut.filter((one) => !left.includes(one.thread)).map((one) => one.thread);
  const resume = () => act(async () => {
    const done = await change<{ threads: { resumed: boolean }[] }>("POST", "/api/v1/resume", { threads: chosen });
    const resumed = done.threads.filter((one) => one.resumed).length;
    await read();
    const gone = done.threads.length - resumed;
    return `${resumed}件を再開した。${gone ? `${gone}件は、もう対象でなかった。` : ""}`;
  });
  if (!cut.length) return said;
  return (
    <>
      <h2>中断した会話の再開</h2>
      <div className="card" data-row>
        {cut.map((one) => (
          <label className="finding" key={one.thread}>
            <input type="checkbox" checked={!left.includes(one.thread)} onChange={(e) => setLeft(e.target.checked ? left.filter((id) => id !== one.thread) : [...left, one.thread])} />
            {nameOf(talks.find((talk) => talk.id === one.thread))}　{one.turn}番　{whyWords(one.why)}　<span className="muted">{clock(one.at)}</span>
          </label>
        ))}
        <button disabled={busy || !chosen.length} onClick={resume}>選んだ{chosen.length}件を再開する</button>
        {said}
      </div>
    </>
  );
}
