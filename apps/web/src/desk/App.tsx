// 利用者が、一通り動かせるだけの小さな画面。
import { useState } from "react";

import { change, settle } from "./api.ts";
import { pick, useView } from "./live.ts";
import { Pick, useAct } from "./parts.tsx";
import { Permits } from "./Permits.tsx";
import { Places } from "./Places.tsx";
import { Talks, nameOf } from "./Talk.tsx";
import { json, modeWords, noticeWords, time } from "./words.ts";

const PAGES = { talks: "会話", permits: "あなたの番", places: "作業場所", notices: "知らせ", settings: "設定" };

export function App() {
  const { phase, why, joined, approvals, unread, server } = useView();
  const [page, setPage] = useState<keyof typeof PAGES>("talks");
  if (phase === "opening") return <p className="empty">開いています。</p>;
  if (phase === "locked") {
    return (
      <main className="locked">
        <h1>Agent Commander Zeus</h1>
        {why && <p className="ask">{why}</p>}
        <p>このブラウザの鍵がありません。端末で <code>acz open</code> を実行すると、画面を開けます。</p>
      </main>
    );
  }
  const waiting = approvals.filter((one) => one.state === "waiting").length;
  const count = { talks: 0, permits: waiting, places: 0, notices: unread, settings: 0 };
  const names = Object.keys(PAGES) as (keyof typeof PAGES)[];
  return (
    <>
      <nav>
        {names.map((name) => <button key={name} aria-current={name === page} onClick={() => setPage(name)}>{PAGES[name]}{count[name] > 0 && ` ${count[name]}`}</button>)}
        <span className={joined ? "note" : "ask"} role="status">{joined ? "つながっている" : "つなぎ直している"}</span>
      </nav>
      {server && !server.push.broker && <p className="ask">git-remote-acz が働かないので、エージェントのpushは失敗します。</p>}
      {server?.push.broker && !server.push.hook && <p className="ask">Gitのフックが働かないので、pushurl のあるリポジトリのpushを受けられません。</p>}
      <main>
        {page === "talks" && <Talks />}
        {page === "permits" && <Permits onTalk={() => setPage("talks")} />}
        {page === "places" && <Places />}
        {page === "notices" && <Notices onTalk={() => setPage("talks")} />}
        {page === "settings" && <Settings />}
      </main>
    </>
  );
}

function Notices({ onTalk }: { onTalk: () => void }) {
  const { notices, talks } = useView();
  const { busy, act, said } = useAct();
  const left = notices.filter((one) => !one.read).map((one) => one.id);
  const read = (ids: string[]) => act(() => settle("/api/v1/notices/read", { notices: ids }));
  return (
    <section className="page">
      <button disabled={busy || !left.length} onClick={() => read(left)}>ここに出ているものを、すべて読んだことにする</button>
      {said}
      {notices.map(({ id, kind, thread, body, at, read: seen }) => (
        <div className={seen ? "card seen" : "card"} key={id}>
          <b>{noticeWords(kind)}</b>　{time(at)}
          {thread && <button className="link" onClick={() => (pick(thread), onTalk())}>{nameOf(talks.find((one) => one.id === thread))}</button>}
          {!seen && <button disabled={busy} onClick={() => read([id])}>読んだ</button>}
          <pre className="note">{json(kind === "agent" ? (body as { text?: string }).text : body)}</pre>
        </div>
      ))}
    </section>
  );
}

function Settings() {
  const { server } = useView();
  const { busy, act, said } = useAct();
  if (!server) return null;
  const save = (body: object) => act(() => change("PATCH", "/api/v1/settings", body));
  return (
    <section className="page">
      <p>承認モード：<Pick label="承認モード" value={server.approval_mode} from={["request_review", "default", "auto", "turbo", "full_access"]} words={modeWords} onPick={(approval_mode) => save({ approval_mode })} /></p>
      <p><label><input type="checkbox" checked={server.auto_resume} disabled={busy} onChange={(e) => save({ auto_resume: e.target.checked })} />利用上限が解けたら、自動で続ける</label></p>
      {said}
      {server.started !== "normal" && <p className="ask">{server.started === "restored" ? "控えから戻した" : "続けて落ちた"}ので、全部の会話を、確かめるまで止めています。会話ごとに外してください。</p>}
      <details>
        <summary>エージェントに渡していない環境変数　{server.withheld.length}件</summary>
        {server.withheld.map(({ name, why }) => <p className="note" key={name}>{name}（{why}）</p>)}
      </details>
      <p className="note">版 {server.version}</p>
    </section>
  );
}
