// 許可とpushの確認、まとめての許し。
import { useState } from "react";

import { settle } from "./api.ts";
import { pick, useView } from "./live.ts";
import { Fold, Pick, useAct } from "./parts.tsx";
import { Audience, Works } from "./Places.tsx";
import { nameOf } from "./Talk.tsx";
import type { Approval } from "./types.ts";
import { approvalWords, audienceWords, findingWords, json, kindWords, sendWords, stepWords, time } from "./words.ts";

/** 送り終えていないpushは、決めた後も出しておく。 */
const isOpen = (one: Approval) => one.state === "waiting" || ["sending", "unknown"].includes(one.push?.send_state ?? "");

export function Permits({ onTalk }: { onTalk: () => void }) {
  const { approvals, grants, talks } = useView();
  const { busy, act, said } = useAct();
  const open = approvals.filter(isOpen);
  const ended = approvals.filter((one) => one.push && !isOpen(one)).reverse().slice(0, 10);
  const go = (id: string) => (pick(id), onTalk());
  return (
    <section className="page">
      {grants.length > 0 && <h2>まとめて許しているpush</h2>}
      {grants.map((one) => (
        <div className="card" key={one.id}>
          <p>{one.remote} の {one.branch}　{time(one.expires_at)}まで　{one.thread ? nameOf(talks.find((talk) => talk.id === one.thread)) : "どの会話からでも"}</p>
          {one.pushes.map((push) => <p className="note" key={push.approval}>{time(push.at)}　{sendWords(push.send_state)}</p>)}
          <button disabled={busy} onClick={() => act(() => settle(`/api/v1/push-grants/${one.id}/revoke`, {}))}>取り消す</button>
        </div>
      ))}
      {said}
      <h2>答えを待っているもの</h2>
      {open.length === 0 && <p className="empty">ありません。</p>}
      {open.map((one) => (
        <div key={one.id}>
          <button className="link" onClick={() => go(one.thread)}>{nameOf(talks.find((talk) => talk.id === one.thread))}</button>
          <Permit permit={one} />
        </div>
      ))}
      {ended.length > 0 && <h2>終わったpush</h2>}
      {ended.map((one) => (
        <p className="note" key={one.id}>{time(one.created_at)}　{one.push?.remote}　{one.subject.refs?.map((ref) => ref.name).join("、")}　{one.push?.send_state ? sendWords(one.push.send_state) : approvalWords(one.state)}　{one.push?.send_words}</p>
      ))}
    </section>
  );
}

export const Permit = ({ permit }: { permit: Approval }) => (permit.kind === "ask" ? <Question permit={permit} /> : <Confirm permit={permit} />);

/** `acz ask` の問い。答えは、尋ねた会話の次の入力になる。 */
function Question({ permit: { id, state, answer, subject } }: { permit: Approval }) {
  const [text, setText] = useState("");
  const { busy, act, said } = useAct();
  const at = `/api/v1/approvals/${id}`;
  const reply = (words: string) => act(() => settle(`${at}/reply`, { text: words }));
  return (
    <div className="card permit" aria-label="問い" role="group">
      <b>エージェントからの問い</b>
      <pre>{subject.question}</pre>
      {state === "waiting" ? (
        <>
          {subject.choices?.map((one) => <p key={one}><button disabled={busy} onClick={() => reply(one)}>{one}</button></p>)}
          <p>
            <textarea aria-label="答え" placeholder="答え" value={text} onChange={(e) => setText(e.target.value)} />
            <button disabled={busy || !text.trim()} onClick={() => reply(text)}>答える</button>
            <button disabled={busy} title="エージェントには、何も届きません" onClick={() => act(() => settle(`${at}/dismiss`, {}))}>答えずに閉じる</button>
          </p>
        </>
      ) : <p className="note">{answer ?? "答えずに閉じた"}</p>}
      {said}
    </div>
  );
}

function Confirm({ permit }: { permit: Approval }) {
  const [text, setText] = useState("");
  const { busy, act, said } = useAct();
  const { subject } = permit;
  const at = `/api/v1/approvals/${permit.id}`;
  const deny = () => act(() => (permit.push ? settle(`${at}/push/deny`, { text }) : settle(`${at}/answer`, { allow: false, text })));
  return (
    <div className="card permit" aria-label={`${kindWords(permit.kind)}の確認`} role="group">
      <b>{kindWords(permit.kind)}　{subject.tool}</b>
      {permit.push ? <Push permit={permit} /> : <Act permit={permit} />}
      {permit.state === "waiting" && (
        <p>
          {!permit.push && <button disabled={busy} onClick={() => act(() => settle(`${at}/answer`, { allow: true, text }))}>許す</button>}
          <button disabled={busy} onClick={deny}>断る</button>
          <input aria-label="伝える言葉" placeholder="エージェントに伝える言葉（なくてもよい）" value={text} onChange={(e) => setText(e.target.value)} />
        </p>
      )}
      {said}
    </div>
  );
}

const Act = ({ permit: { subject } }: { permit: Approval }) => (
  <>
    <pre>{json(subject.act)}</pre>
    {subject.reasons?.map((one) => <p className="note" key={one}>{one}</p>)}
    {subject.outside != null && <p className="note">囲いの外で動かしたいわけ：{json(subject.outside)}</p>}
    <Fold title="届いたままの中身">{json(subject.raw)}</Fold>
  </>
);

function Push({ permit: { id, state, subject, push } }: { permit: Approval }) {
  const { repositories, places, server } = useView();
  const [marked, setMarked] = useState<number[]>([]);
  const [hours, setHours] = useState(0);
  const [every, setEvery] = useState(false);
  const { busy, act, said } = useAct();
  if (!push) return null;
  const at = `/api/v1/approvals/${id}/push`;
  const repository = repositories.find((one) => one.id === push.repository);
  const usual = [8, 4, 1].find((one) => one * 3600 <= (server?.push.grant_seconds ?? 0)) ?? 1;
  const mark = (n: number, on: boolean) => setMarked(on ? [...marked, n] : marked.filter((one) => one !== n));
  const allow = (body: object) => act(() => settle(`${at}/allow`, body));
  return (
    <>
      <p>{places.filter((one) => one.repository === push.repository).map((one) => one.name).join("、") || `リポジトリ ${push.repository.slice(0, 10)}`} から {push.remote} へ　公開の区分：{audienceWords(repository?.audience)}</p>
      {subject.first_host && <p className="ask">初めてのホストです。送り先の今の番号は、まだ確かめていません。</p>}
      {subject.refs?.map((ref) => <p key={ref.name}>{ref.name}：{stepWords(ref.step)}　{ref.before?.slice(0, 10) ?? "なし"} → {ref.after?.slice(0, 10) ?? "なし"}</p>)}
      <Fold title={`送るコミット　${push.commits?.length ?? 0}件`}>{push.commits?.join("\n")}</Fold>
      {!push.findings && <p className="ask">調べています。終わるまで許せません。</p>}
      {push.findings?.length === 0 && <p>見つけたものはありません。</p>}
      {push.findings?.map((one, n) => (
        <label className="finding" key={n}>
          <input type="checkbox" checked={one.seen || marked.includes(n)} disabled={one.seen || state !== "waiting"} onChange={(e) => mark(n, e.target.checked)} />
          {findingWords(one.kind)}：{one.place}{one.seen && "（確かめた）"}
        </label>
      ))}
      {state === "waiting" && (
        <>
          {push.findings?.some((one) => !one.seen) && <button disabled={busy || !marked.length} onClick={() => act(async () => (await settle(`${at}/seen`, { findings: marked }), setMarked([])))}>選んだものに、確かめた印を付ける</button>}
          {repository && <Audience repository={repository} />}
          <p>
            <button disabled={busy} onClick={() => allow({})}>1回だけ許して送る</button>
            {repository?.audience === "private" && <>
              <Pick label="時間" value={String(hours || usual)} from={["1", "4", "8"]} words={(one) => `${one}時間`} onPick={(one) => setHours(Number(one))} />
              <label><input type="checkbox" checked={every} onChange={(e) => setEvery(e.target.checked)} />どの会話からでも</label>
              <button disabled={busy} onClick={() => allow({ hours: hours || usual, every_thread: every })}>まとめて許して送る</button>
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
