// エージェントが利用者の判断として残した記録。元の発言を、書いたまま出す。
import { ask } from "./api.ts";
import { type Opened, type Turn } from "./inbox.ts";
import { pick, useView } from "./live.ts";
import { openPeek } from "./Peek.tsx";
import { refName } from "./given.ts";
import { marked, visible } from "./permit.ts";
import { Recorded as Content } from "./Recorded.tsx";
import { type Proxy, type Recorded, SAID_WORDS, type Said, judgmentWords, ownWords, sourceTalk, unreadWhy } from "./proxy.ts";
import type { Item } from "./Shown.tsx";
import { nameOf, time } from "./words.ts";

export const open = (ref: string, record?: string) =>
  ask<Opened<Item> & { record?: Recorded | null }>("GET", `/api/v1/outside?ref=${encodeURIComponent(ref)}${record ? `&record=${encodeURIComponent(record)}` : ""}`);
export const said = (source: string) => ask<Said>("GET", `/api/v1/outside/said?source=${encodeURIComponent(source)}`);

export function ProxyView({ turn, proxy: { record, said, name } }: { turn: Turn; proxy: Proxy }) {
  const { talks } = useView();
  const titleOf = (id: string) => nameOf(talks.find((one) => one.id === id));
  const from = record.source ? sourceTalk(record.source) : null;
  const unread = unreadWhy(record);
  // 差し戻しと、前後の様子は、中身の中に理由が出る
  const shownReason = record.content?.kind !== "returned" && record.content?.kind !== "events";
  return (
    <>
      <p><b>エージェントが、あなたの判断として記録しました</b></p>
      <p>記録した人：{visible(name)}{ownWords(turn) && <b className="bad">　{ownWords(turn)}</b>}</p>
      <section className="recorded" aria-label="記録した中身">
        <p>記録：{judgmentWords(turn.judgment)}（{time(record.at)}）</p>
        {unread ? <p className="warn">何を記録したかを取得できないので、認められない：{visible(unread)}</p> : <Content content={record.content!} />}
        {shownReason && record.reason && <p>記録に書かれた理由：{visible(record.reason)}</p>}
      </section>
      {!record.source && <p className="warn">どの発言が元か、決められない。</p>}
      {record.source && !from && <p className="warn">元：{visible(record.source)}（この画面では開けない）</p>}
      {from && said && (
        <>
          <h4>元の発言（「{titleOf(from.talk)}」の{from.turn}番）</h4>
          {SAID_WORDS[said.state] && <p className="warn">{SAID_WORDS[said.state]}</p>}
          {said.words.map((one, n) => (
            <div key={n}>
              {one.question && <><p className="muted">尋ねた文</p><pre>{marked(one.question)}</pre></>}
              <p className="muted">あなたの発言（{time(one.at)}）</p>
              <pre>{marked(one.text)}</pre>
            </div>
          ))}
          {said.from && <p className="muted">分岐して写した応答。元は{refName(said.from, "", titleOf)}。</p>}
          {talks.some((one) => one.id === from.talk) && <button onClick={() => pick(from.talk)}>会話を開く</button>}
        </>
      )}
      <p><button onClick={() => openPeek(turn.ref)}>対象の中身を見る</button></p>
    </>
  );
}
