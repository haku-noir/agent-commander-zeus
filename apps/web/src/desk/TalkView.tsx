// 開いた会話。上に、題と止めている理由。下に、待っている入力と入力欄。
import { Fragment, useEffect, useRef, useState } from "react";

import { change } from "./api.ts";
import { Waiting, Write } from "./Composer.tsx";
import { CloseDialog, SwitchDialog } from "./Dialogs.tsx";
import { type Choose, Holds } from "./Holds.tsx";
import { pick, readOlder, useView } from "./live.ts";
import { answered } from "./merge.ts";
import { ActorDialog } from "./NewTalk.tsx";
import { useAct } from "./parts.tsx";
import { TalkPermits } from "./Permits.tsx";
import { Continued } from "./TalkOps.tsx";
import { TurnView } from "./Turn.tsx";
import { takeWanted } from "./Yours.tsx";
import { lostMarks } from "./state.ts";
import type { Talk } from "./types.ts";
import { cliWords, nameOf, providerName, shownName } from "./words.ts";

export function TalkView({ id, onSide }: { id: string; onSide: () => void }) {
  const { talks, listed, turns, lost, events, older, writing, places, profiles } = useView();
  const talk = talks.find((one) => one.id === id);
  const { busy, act, said } = useAct();
  const end = useRef<HTMLDivElement>(null);
  const near = useRef(true);
  const [dialog, setDialog] = useState<Choose | "close" | null>(() => takeWanted(id));
  const close = () => setDialog(null);
  useEffect(() => {
    if (near.current) end.current?.scrollIntoView();
  }, [turns, events, writing]);
  const back = <button className="back" onClick={() => pick(null)}>一覧へ</button>;
  if (!talk) return <main className="talk">{back}<p className="empty">{listed ? "この会話は、取得できません。消したか、控えから戻したためかもしれません。" : "読んでいます。"}</p></main>;
  // 記録を読んでいない応答は、まだ出さない
  const from = older.events ? (events[0]?.turn ?? 0) : 0;
  const shown = answered(turns).filter((one) => one.state !== "waiting" && (one.number >= from || one.order === null));
  const marks = lostMarks(lost, shown.map((one) => one.number), older.turns);
  const gone = (before: number | null) => marks.filter((one) => one.before === before).map((one) => <p className="warn" key={one.words}>{one.words}</p>);
  const role = profiles.find((one) => one.id === talk.profile);
  // 前の応答の実際のモデルは、替える前のプロバイダのものかもしれないので、ここには出さない
  const model = talk.model ?? (role?.run.provider === talk.provider ? role?.run.model : null);
  return (
    <main className="talk" aria-label="開いた会話">
      <header>
        <h1>{back}<span title={nameOf(talk)}>{nameOf(talk)}</span>{!talk.archived_at && <button onClick={() => setDialog({ to: "other" })}>プロバイダを替える</button>}<button className="only-narrow" onClick={onSide}>現在地</button></h1>
        <p className="muted">
          {shownName(places.find((one) => one.id === talk.workspace)?.name, "作業場所は取得できない")} ・ {shownName(role?.name, "役割は取得できない")} ・ {providerName(talk.provider)}{model && `（${model}）`} ・ {cliWords(talk.link)}
          {talk.link?.kept && <button onClick={() => setDialog("close")}>CLIを閉じる…</button>}
        </p>
        <Settings talk={talk} />
      </header>
      <Continued talk={talk} turns={turns} />
      <Holds talk={talk} turns={turns} choose={setDialog} />
      <div className="log" onScroll={({ currentTarget: log }) => (near.current = log.scrollHeight - log.scrollTop - log.clientHeight < 80)}>
        {(older.events || older.turns) && <button disabled={busy} onClick={() => act(readOlder)}>前を読む</button>}
        {shown.map((turn) => (
          <Fragment key={turn.number}>
            {gone(turn.number)}
            <TurnView talk={talk} turn={turn} events={events} writing={writing?.turn === turn.number ? writing.text : ""} />
          </Fragment>
        ))}
        {gone(null)}
        <TalkPermits talk={id} />
        {said}
        <div ref={end} />
      </div>
      <Waiting talk={talk} turns={turns} />
      <Write talk={talk} turns={turns} />
      {dialog === "close" && <CloseDialog talk={talk} onClose={close} />}
      {dialog === "actor" && <ActorDialog talk={talk} onClose={close} />}
      {typeof dialog === "object" && dialog && <SwitchDialog talk={talk} same={dialog.to === "same"} onClose={close} />}
    </main>
  );
}

function Settings({ talk }: { talk: Talk }) {
  const [to, setTo] = useState({ title: talk.title ?? "", model: talk.model ?? "", effort: talk.effort ?? "" });
  // 題を書き始めたときに見ていた番号。直すまでの間に変わっていれば、断られる
  const [from, setFrom] = useState<number | null>(null);
  const { server } = useView();
  const { busy, act, said } = useAct();
  const save = () => act(async () => {
    const title = from !== null && to.title ? { title: to.title, rev: from, generation: server?.generation } : {};
    await change("PATCH", `/api/v1/threads/${talk.id}`, { ...title, model: to.model || null, effort: to.effort || null });
    setFrom(null);
    return "変えた。モデルと努力度は、次の応答から効く";
  });
  const field = (name: keyof typeof to, label: string) => (
    <label>{label}<input value={to[name]} onChange={(e) => (name === "title" && from === null && setFrom(talk.rev), setTo({ ...to, [name]: e.target.value }))} /></label>
  );
  return (
    <details>
      <summary>題とモデル</summary>
      <p>{field("title", "題")}{field("model", "モデル（空なら初めの値）")}{field("effort", "努力度（空なら初めの値）")}<button disabled={busy} onClick={save}>変える</button></p>
      {said}
    </details>
  );
}
