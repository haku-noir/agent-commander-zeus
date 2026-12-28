// 許可と問いの欄、pushの確認、まとめての許し。
import { type KeyboardEvent, type ReactNode, useEffect, useState } from "react";

import { ask, change, settle } from "./api.ts";
import { useView } from "./live.ts";
import { Fold, Pick, useAct } from "./parts.tsx";
import { clip, lines, startsAt, type Step, steps, visible, written } from "./permit.ts";
import { Audience, Works } from "./Places.tsx";
import { Lines, PushDiff, usePushDiff } from "./PushDiff.tsx";
import { Lingering, useArmed } from "./steady.tsx";
import type { Approval, Grant } from "./types.ts";
import { approvalWords, audienceWords, findingWords, json, kindWords, nameOf, sendWords, stepWords, time } from "./words.ts";
import { isOpen, oldest } from "./yours.ts";

/** `head` は、欄の中の一番上に出す。 */
export const Permit = ({ permit, head }: { permit: Approval; head?: ReactNode }) =>
  permit.kind === "ask" ? <Question permit={permit} head={head} /> : <Confirm permit={permit} head={head} />;

/** 開いた会話の、答えを待っている許可。答えた欄は、結果を出して少し残す。 */
export function TalkPermits({ talk }: { talk: string }) {
  const { approvals } = useView();
  const waiting = oldest(approvals.filter((one) => one.thread === talk && one.state === "waiting"), (one) => one.created_at);
  return (
    <Lingering of={waiting.map((one) => ({ key: one.id, item: one }))}>
      {(one) => <Permit permit={approvals.find((now) => now.id === one.id) ?? one} />}
    </Lingering>
  );
}

/** 押しっぱなしのEnterでは、次の欄に進めない。 */
const once = (event: KeyboardEvent) => event.repeat && event.key === "Enter" && event.preventDefault();

/** `acz ask` の問い。答えは、尋ねた会話の次の入力になる。 */
function Question({ permit: { id, state, answer, subject }, head }: { permit: Approval; head?: ReactNode }) {
  const [text, setText] = useState("");
  const { busy, act, said } = useAct();
  const armed = useArmed();
  const off = busy || !armed;
  const at = `/api/v1/approvals/${id}`;
  const reply = (words: string) => act(() => settle(`${at}/reply`, { text: words }));
  return (
    <div className="card permit" aria-label="問い" role="group" onKeyDown={once}>
      {head}
      <b>エージェントからの問い</b>
      <pre>{subject.question}</pre>
      {state === "waiting" ? (
        <>
          {subject.choices?.map((one) => <p key={one}><button disabled={off} onClick={() => reply(one)}>{one}</button></p>)}
          <p>
            <textarea aria-label="答え" placeholder="答え" value={text} onChange={(e) => setText(e.target.value)} />
            <button disabled={off || !text.trim()} onClick={() => reply(text)}>答える</button>
            <button disabled={off} title="エージェントには、何も届きません" onClick={() => act(() => settle(`${at}/dismiss`, {}))}>答えずに閉じる</button>
          </p>
        </>
      ) : <p className="said">{answer ?? (state === "withdrawn" ? approvalWords(state) : "答えずに閉じた")}</p>}
      {said}
    </div>
  );
}

function Confirm({ permit, head }: { permit: Approval; head?: ReactNode }) {
  const [text, setText] = useState("");
  // 長くて省いたものは、全部を出すまで許せない
  const [whole, setWhole] = useState(false);
  const { busy, act, said } = useAct();
  const armed = useArmed();
  const off = busy || !armed;
  const { subject, state, push } = permit;
  const at = `/api/v1/approvals/${permit.id}`;
  const todo = push ? [] : steps(subject.act);
  const hidden = !whole && todo.some((step) => step.target !== null && clip(step.target).omitted > 0);
  const deny = () => act(() => (push ? settle(`${at}/push/deny`, { text }) : settle(`${at}/answer`, { allow: false, text })));
  return (
    <div className="card permit" aria-label={`${kindWords(permit.kind)}の確認`} role="group" onKeyDown={once}>
      {head}
      <b>{kindWords(permit.kind)}　{subject.tool && visible(subject.tool)}</b>
      {push ? <Push permit={permit} off={off} /> : <Act permit={permit} todo={todo} whole={whole} onWhole={() => setWhole(true)} />}
      {state === "waiting" ? (
        <>
          {!push && <p className="muted">{hidden ? "全部を出すまで、許せない。" : "許すのは、この1回だけ。"}</p>}
          <p>
            {!push && <button disabled={off || hidden} onClick={() => act(() => settle(`${at}/answer`, { allow: true, text }))}>許す</button>}
            <button disabled={off} onClick={deny}>断る</button>
            <input aria-label="伝える言葉" placeholder="エージェントに伝える言葉（なくてもよい）" value={text} onChange={(e) => setText(e.target.value)} />
          </p>
        </>
      ) : <p className="said">{approvalWords(state)}</p>}
      {said}
    </div>
  );
}

function Act({ permit: { thread, subject }, todo, whole, onWhole }: { permit: Approval; todo: Step[]; whole: boolean; onWhole: () => void }) {
  const { talks, places } = useView();
  const place = places.find((one) => one.id === talks.find((talk) => talk.id === thread)?.workspace);
  const from = startsAt(subject.from);
  const made = todo.some((step) => step.writes) ? written(subject.raw) : null;
  return (
    <>
      {todo.map((step, n) => {
        const cut = step.target === null || whole ? null : clip(step.target);
        const target = cut?.omitted ? cut.head : step.target;
        return (
          <div key={n}>
            <p>{step.words}</p>
            {target !== null && <pre className="target">{lines(target)}</pre>}
            {!!cut?.omitted && <p className="warn">ここから後ろの{cut.omitted}文字を省いた。<button onClick={onWhole}>全部を出す</button></p>}
          </div>
        );
      })}
      {!!made?.parts.length && (
        <div className="diff written">
          {made.parts.map((part, n) => (
            <div key={n}>
              <p className="muted">書く中身　{visible(part.name)}　{part.lines.length}行</p>
              <Lines of={part.lines} />
            </div>
          ))}
        </div>
      )}
      <p className="muted">会話の作業場所：{place ? `${visible(place.name)}（${place.path}）` : "取得できない"}</p>
      {from && <p className="warn">{from}</p>}
      {subject.reasons?.map((one) => <p className="muted" key={one}>確認するわけ：{one}</p>)}
      {subject.outside != null && <p className="warn">囲いの外で動かそうとしている。エージェントが書いたわけ：{visible(json(subject.outside))}</p>}
      <Fold title="届いたままの中身" open={todo.some((step) => !step.sure && !(step.writes && made?.whole))}>{visible(json(subject.raw))}</Fold>
    </>
  );
}

/** 調べられなかった所の種類。見つけたものと分けて出す。 */
const UNSCANNED = ["binary", "too_large", "over_total", "stored_elsewhere", "submodule", "unknown_encoding", "not_here", "not_commit", "more_unscanned"];
const branch = (name: string) => name.replace(/^refs\/(heads\/)?/, "");

function Push({ permit: { id, state, subject, push }, off }: { permit: Approval; off: boolean }) {
  const { repositories, places, server } = useView();
  const [marked, setMarked] = useState<number[]>([]);
  const [hours, setHours] = useState(0);
  const [every, setEvery] = useState(false);
  const { busy, act, said } = useAct();
  const read = usePushDiff(id, state === "waiting");
  if (!push) return null;
  const at = `/api/v1/approvals/${id}/push`;
  const repository = repositories.find((one) => one.id === push.repository);
  const usual = [8, 4, 1].find((one) => one * 3600 <= (server?.push.grant_seconds ?? 0)) ?? 1;
  const mark = (n: number, on: boolean) => setMarked(on ? [...marked, n] : marked.filter((one) => one !== n));
  const allow = (body: object) => act(() => settle(`${at}/allow`, body));
  const scanned = (kind: string) => !UNSCANNED.includes(kind);
  const found = (unscanned: boolean) =>
    push.findings?.map((one, n) => scanned(one.kind) !== unscanned && (
      <label className="finding" key={n}>
        <input type="checkbox" checked={one.seen || marked.includes(n)} disabled={one.seen || state !== "waiting"} onChange={(e) => mark(n, e.target.checked)} />
        {findingWords(one.kind)}：{visible(one.place)}{one.seen && "（確かめた）"}
      </label>
    ));
  // `push.commits` は、ブランチの先の番号だけ。件数は、差分を作るときに数える
  const commits = read.diff ? `コミット${read.diff.total}件` : "コミット";
  const lost = subject.refs?.filter((ref) => ref.step === "forced" || ref.step === "delete") ?? [];
  return (
    <>
      <p>{places.filter((one) => one.repository === push.repository).map((one) => visible(one.name)).join("、") || `リポジトリ ${push.repository.slice(0, 10)}`} から {visible(push.remote)} へ　公開の区分：{audienceWords(repository?.audience)}</p>
      {subject.first_host && <p className="warn">初めてのホストです。送り先の今の番号は、まだ確かめていません。</p>}
      {subject.by_hook && <p className="muted">Gitのフックで受けたpush。</p>}
      {subject.refs?.map((ref) => <p key={ref.name}>{visible(ref.name)}：{stepWords(ref.step)}　{ref.before?.slice(0, 10) ?? "なし"} → {ref.after?.slice(0, 10) ?? "なし"}</p>)}
      {state === "waiting" && <PushDiff {...read} />}
      {!push.findings && <p className="warn">調べています。終わるまで許せません。</p>}
      {push.findings && !push.findings.some((one) => scanned(one.kind)) && <p>見つけたものはありません。</p>}
      {push.findings?.some((one) => scanned(one.kind)) && <><p><b>見つけたもの</b></p>{found(false)}</>}
      {push.findings?.some((one) => !scanned(one.kind)) && <><p><b>調べていない部分</b></p>{found(true)}</>}
      {state === "waiting" && (
        <>
          {push.findings?.some((one) => !one.seen) && <button disabled={busy || !marked.length} onClick={() => act(async () => (await settle(`${at}/seen`, { findings: marked }), setMarked([])))}>選んだものに、確かめた印を付ける</button>}
          {repository && <Audience repository={repository} />}
          <p className={lost.length ? "warn" : undefined}>
            許すと、{commits}を {visible(push.remote)} の {subject.refs?.map((ref) => branch(ref.name)).join("、")} に送る。
            {lost.length > 0 && `${lost.map((ref) => `${branch(ref.name)}は${stepWords(ref.step)}`).join("、")}。`}
            送ったものは取り消せない。
          </p>
          <p className="muted">このPCの中の送り先では、送り先のフックは動かない。Git LFSの実体は送らない。</p>
          <p>
            <button disabled={off || busy} onClick={() => allow({})}>1回だけ許して送る</button>
            {repository?.audience === "private" && <>
              <Pick label="時間" value={String(hours || usual)} from={["1", "4", "8"]} words={(one) => `${one}時間`} onPick={(one) => setHours(Number(one))} />
              <label><input type="checkbox" checked={every} onChange={(e) => setEvery(e.target.checked)} />どの会話からでも</label>
              <button disabled={off || busy} onClick={() => allow({ hours: hours || usual, every_thread: every })}>まとめて許して送る</button>
            </>}
          </p>
        </>
      )}
      {push.send_state && <p>{sendWords(push.send_state)}　{push.send_words}</p>}
      {push.send_state === "unknown" && <button disabled={busy} onClick={() => act(() => settle(`${at}/check`))}>送り先を、もう一度確かめる</button>}
      <Works of={id} />
      {said}
    </>
  );
}

export function Grants() {
  const { grants } = useView();
  if (!grants.length) return null;
  return (
    <>
      <h2>まとめて許しているpush</h2>
      {grants.map((one) => <GrantCard key={one.id} grant={one} />)}
    </>
  );
}

function GrantCard({ grant }: { grant: Grant }) {
  const { talks, server } = useView();
  const [hours, setHours] = useState(1);
  const [every, setEvery] = useState(grant.thread === null);
  const { busy, act, said } = useAct();
  const at = `/api/v1/push-grants/${grant.id}`;
  const most = [1, 4, 8].filter((one) => one * 3600 <= (server?.push.grant_seconds ?? 0));
  return (
    <div className="card" data-row>
      <p>{visible(grant.remote)} の {visible(grant.branch)}　{time(grant.expires_at)}まで　{grant.thread ? nameOf(talks.find((talk) => talk.id === grant.thread)) : "どの会話からでも"}</p>
      {grant.pushes.map((push) => <Sent key={push.approval} {...push} />)}
      <p>
        <Pick label="時間" value={String(hours)} from={(most.length ? most : [1]).map(String)} words={(one) => `${one}時間`} onPick={(one) => setHours(Number(one))} />
        <label><input type="checkbox" checked={every} disabled={grant.thread === null} onChange={(e) => setEvery(e.target.checked)} />どの会話からでも</label>
        <button disabled={busy} onClick={() => act(() => change("POST", `${at}/renew`, { hours, every_thread: every }))}>時間を選び直す</button>
        <button disabled={busy} onClick={() => act(() => settle(`${at}/revoke`, {}))}>取り消す</button>
      </p>
      {said}
    </div>
  );
}

/** 許しで送ったもの一つ。どの会話の、何を送り、調べて何があったか。 */
function Sent({ approval, at, send_state }: Grant["pushes"][number]) {
  const { approvals, talks } = useView();
  const known = approvals.find((one) => one.id === approval);
  const [read, setRead] = useState<Approval | null>(null);
  useEffect(() => {
    if (!known) void ask<Approval>("GET", `/api/v1/approvals/${approval}`).then(setRead, () => setRead(null));
  }, [approval, !known]);
  const one = known ?? read;
  const commits = one?.push?.commits;
  const found = one?.push?.findings?.length;
  return (
    <p className="muted">
      {[
        time(at),
        one ? nameOf(talks.find((talk) => talk.id === one.thread)) : "会話は取得できない",
        sendWords(send_state ?? ""),
        commits ? `送った先の番号 ${commits.map((commit) => commit.slice(0, 8)).join(" ")}` : "番号は取得できない",
        `検査で見つけたもの：${found === undefined ? "取得できない" : found ? `${found}件` : "なし"}`,
      ].join("　")}
    </p>
  );
}

export function EndedPushes() {
  const { approvals } = useView();
  const ended = approvals.filter((one) => one.push && !isOpen(one)).reverse().slice(0, 10);
  if (!ended.length) return null;
  return (
    <>
      <h2>終わったpush</h2>
      {ended.map((one) => (
        <p className="muted" key={one.id}>{time(one.created_at)}　{one.push?.remote}　{one.subject.refs?.map((ref) => ref.name).join("、")}　{one.push?.send_state ? sendWords(one.push.send_state) : approvalWords(one.state)}　{one.push?.send_words}</p>
      ))}
    </>
  );
}
