// 知らせの画面。会話ごとにまとめ、初めの3件のほかは畳む。
import { settle } from "./api.ts";
import { go, pick, useView } from "./live.ts";
import { bundles } from "./notices.ts";
import { useAct } from "./parts.tsx";
import type { Notice } from "./types.ts";
import { openWipe } from "./Wipe.tsx";
import { clock, nameOf, noticeText, noticeTitle } from "./words.ts";

const SHOWN = 3;

export function Notices() {
  const { notices, talks } = useView();
  const { busy, act, said } = useAct();
  const left = notices.filter((one) => !one.read).map((one) => one.id);
  const read = (ids: string[]) => act(() => settle("/api/v1/notices/read", { notices: ids }));
  const one = ({ id, kind, body, at, read: seen }: Notice) => {
    const text = noticeText(kind, body);
    return (
      <div className={seen ? "card seen" : "card"} key={id}>
        <b>{noticeTitle(kind, body)}</b>　<span className="muted">{clock(at)}</span>
        {!seen && <button disabled={busy} onClick={() => read([id])}>読んだ</button>}
        {text && <pre>{text}</pre>}
        {kind === "erasure_unfinished" && <button onClick={() => openWipe((body as { op: string }).op)}>消去の続きを開く…</button>}
      </div>
    );
  };
  return (
    <section className="page">
      <button disabled={busy || !left.length} onClick={() => read(left)}>ここに出ているものを、すべて読んだことにする</button>
      {said}
      {notices.length === 0 && <p className="empty">知らせはありません。</p>}
      {bundles(notices).map((group) => (
        <section key={group.thread ?? ""} aria-label="知らせの組">
          <h2>
            {group.thread ? <button className="link" onClick={() => (pick(group.thread), go("talks"))}>{nameOf(talks.find((talk) => talk.id === group.thread))}</button> : "全体"}
            {group.unread.length > 0 && <button disabled={busy} onClick={() => read(group.unread)}>この{group.unread.length}件を読んだことにする</button>}
          </h2>
          {group.notices.slice(0, SHOWN).map(one)}
          {group.notices.length > SHOWN && (
            <details>
              <summary>ほか{group.notices.length - SHOWN}件</summary>
              {group.notices.slice(SHOWN).map(one)}
            </details>
          )}
        </section>
      ))}
    </section>
  );
}
