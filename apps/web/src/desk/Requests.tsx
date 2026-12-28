// 「担当と依頼」のページ。会話ごとに、担当、受けた依頼と出した依頼、誰の番か、待っている相手、止めている理由を並べる。
// 本文と題は、エージェントが書いたものなので、文字としてだけ出す。
import { useEffect, useState } from "react";

import { ask, change } from "./api.ts";
import { type Decision, decisionWords, latestFor } from "./inbox.ts";
import { showGiven } from "./Jobs.tsx";
import { go, pick, reread, useView } from "./live.ts";
import { Dialog, useAct } from "./parts.tsx";
import { marked, visible } from "./permit.ts";
import { actorWords, KIND_WORDS, type Letter, type Requests, seats, stageWords, type Stuck, type StuckRun } from "./requests.ts";
import { holdName } from "./state.ts";
import { time, nameOf } from "./words.ts";

let wanted: string | null = null;

/** その会話の欄を見せるように、このページへ移る */
export function showRequests(thread: string) {
  wanted = thread;
  go("requests");
}

/** 読むたびに、前に読んだものは残す。読めなければ、わけを出す */
function useRead<T>(path: string, when: unknown[]) {
  const [read, setRead] = useState<T | null>(null);
  const [failed, setFailed] = useState("");
  const [again, setAgain] = useState(0);
  useEffect(() => {
    let gone = false;
    ask<T>("GET", path).then(
      (found) => gone || (setRead(found), setFailed("")),
      (error: Error) => gone || setFailed(error.message),
    );
    return () => void (gone = true);
  }, [path, again, ...when]);
  return { read, failed, reload: () => setAgain((n) => n + 1) };
}

function useName() {
  const { talks } = useView();
  return (thread: string) => {
    const talk = talks.find((one) => one.id === thread);
    return talk ? nameOf(talk) : "一覧にない会話";
  };
}

function To({ thread }: { thread: string }) {
  const name = useName();
  return <button className="link" onClick={() => pick(thread)}>{name(thread)}</button>;
}

function Letters({ of }: { of: Letter[] }) {
  const name = useName();
  return (
    <ul>
      {of.map((one) => (
        <li key={one.id} className="letter">
          <p>{KIND_WORDS[one.kind]}：<To thread={one.sender} />から<To thread={one.receiver} />へ</p>
          <p className="muted">{stageWords(one, name)}（{time(one.created_at)}に送った{one.task_ref && `。${one.task_ref}@${one.task_version}`}）</p>
          <pre>{marked(one.body.replace(/\r\n/g, "\n"))}</pre>
        </li>
      ))}
    </ul>
  );
}

export function RequestsPage() {
  const { talks, server, beat, listed } = useView();
  const name = useName();
  const linked = !!server?.connected.wmh;
  const { read, failed, reload } = useRead<Requests>("/api/v1/requests", [talks, beat]);
  useEffect(() => {
    if (!read || !listed || !wanted) return;
    document.getElementById(`of-${wanted}`)?.scrollIntoView();
    wanted = null;
  }, [read, listed]);
  const silent = read?.letters.filter((one) => one.silent_at) ?? [];
  const rows = seats(talks, read?.letters ?? []);
  return (
    <section className="page">
      {failed && <p className="warn">依頼と返信を取得できない：{failed} <button onClick={reload}>もう一度読む</button></p>}
      {!read && !failed && <p className="muted">読んでいる。</p>}
      {read && (
        <>
          <section aria-label="返信のないもの">
            <h2>返信のないもの</h2>
            {silent.length ? <div className="card"><Letters of={silent} /></div> : <p className="muted">返信のないものはない。</p>}
          </section>
          <section aria-label="待ちの輪">
            <h2>互いに待っている（待ちの輪）</h2>
            {!read.cycles.length && <p className="muted">待ちの輪はない。</p>}
            {read.cycles.map((cycle) => (
              <div key={cycle.join()} className="card">
                <p className="warn">互いの返事を待っていて、どれも動いていない。どれかの会話に書くか、止めて片付ける。</p>
                <Letters of={read.letters.filter((one) => cycle.includes(one.id))} />
              </div>
            ))}
          </section>
        </>
      )}
      <Runs linked={linked} />
      {read && (
        <>
          <h2>会話ごと</h2>
          {!linked && <p className="muted">WMHにつないでいないので、担当は出ない。</p>}
          {linked && <p><button onClick={showGiven}>担当に任せたものを見る</button></p>}
          {!rows.length && <p className="empty">依頼も、担当も、止まっている会話もありません。</p>}
          {rows.map(({ talk, received, sent, waitingFor }) => (
            <section key={talk.id} id={`of-${talk.id}`} className="card" aria-label={`${name(talk.id)}の担当と依頼`}>
              <h3><To thread={talk.id} /></h3>
              <p className="muted">{[actorWords(talk, linked), talk.link?.now === "answering" && "応答中", ...talk.holds.map((hold) => holdName(hold.reason))].filter(Boolean).join("　")}</p>
              {!!waitingFor.length && <p>待っている相手：{waitingFor.map((thread) => <To key={thread} thread={thread} />)}</p>}
              {!!received.length && <><h4>受けた依頼</h4><Letters of={received} /></>}
              {!!sent.length && <><h4>出した依頼</h4><Letters of={sent} /></>}
            </section>
          ))}
        </>
      )}
    </section>
  );
}

/** 止まった担当の試行が、WMHで実行中のまま残っているもの */
function Runs({ linked }: { linked: boolean }) {
  const { talks, decided } = useView();
  // 会話の様子か、送った判断が変わったら、読み直す
  const seen = [talks.map((one) => `${one.id} ${one.link?.now} ${one.holds.length} ${one.actor?.ref}`).join(), decided.map((one) => `${one.op} ${one.state}`).join(), linked];
  const { read, failed, reload } = useRead<Stuck>("/api/v1/requests/stuck", seen);
  const [open, setOpen] = useState<string | null>(null);
  const picked = read?.runs?.find((one) => one.ref === open);
  return (
    <section aria-label="止まった担当の試行">
      <h2>止まった担当の、実行中のままの試行</h2>
      {failed && <p className="warn">取得できない：{failed} <button onClick={reload}>もう一度読む</button></p>}
      {!read && !failed && <p className="muted">読んでいる。</p>}
      {read?.state === "unlinked" && <p className="muted">WMHにつないでいないので、調べていない。</p>}
      {read?.state === "unavailable" && <p className="warn">取得できない：{read.why} <button onClick={reload}>もう一度読む</button></p>}
      {read?.state === "read" && (
        <>
          {read.more && <p className="warn">実行中の試行が多いので、全部は調べていない。</p>}
          {!read.runs!.length && <p className="muted">{read.more ? "調べた分には、ない。" : "ない。"}</p>}
          {read.runs!.map((run) => <Run key={run.ref} run={run} onSettle={() => setOpen(run.ref)} />)}
        </>
      )}
      {picked && <Settle run={picked} position={read!.position} onDone={reload} onClose={() => setOpen(null)} />}
    </section>
  );
}

function Run({ run, onSettle }: { run: StuckRun; onSettle: () => void }) {
  const { decided } = useView();
  const last = latestFor(decided, run.ref);
  return (
    <div className="card" data-run={run.ref}>
      <p><b>{visible(run.title ?? run.ref)}</b></p>
      <p className="muted">
        担当の会話：{run.thread ? <To thread={run.thread} /> : "この担当のいる会話はない"}　始めた会話：<To thread={run.from} />
        {run.started_at && `　${time(run.started_at)}に始めた`}
      </p>
      {last && <p className="said">{decisionWords(last)}</p>}
      {last?.state !== "pending" && <button onClick={onSettle}>「不明」にする…</button>}
    </div>
  );
}

function Settle({ run, position, onDone, onClose }: { run: StuckRun; position: string | null; onDone: () => void; onClose: () => void }) {
  const [reason, setReason] = useState("");
  const { busy, act, said } = useAct();
  const send = () => act(async () => {
    const done = await change<Decision>("POST", "/api/v1/decisions", {
      what: "run.settle", ref: run.ref, expect: run.rev, position, input: { to: "unknown", reason },
    });
    await reread.decisions();
    onDone();
    if (done.state === "done") return onClose();
    return decisionWords(done);
  });
  return (
    <Dialog title="試行を「不明」にする" onClose={onClose}>
      <p>「{visible(run.title ?? run.ref)}」の試行を、結果が分からないまま終わらせる。実行したことは元に戻らず、終わらせた試行は、実行中に戻せない。</p>
      <p><textarea aria-label="わけ" data-first value={reason} onChange={(e) => setReason(e.target.value)} placeholder="わけ" /></p>
      <p>
        <button disabled={busy || !reason.trim()} onClick={send}>「不明」にする</button>
        <button onClick={onClose}>やめる</button>
      </p>
      {said}
    </Dialog>
  );
}
