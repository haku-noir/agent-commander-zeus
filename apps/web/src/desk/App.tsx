// 画面の枠。上の帯で、画面を選ぶ。
import { useEffect, useState } from "react";

import { settle, change } from "./api.ts";
import { type Page, go, pick, useView } from "./live.ts";
import { Pick, useAct, useWide } from "./parts.tsx";
import { Permits } from "./Permits.tsx";
import { Places } from "./Places.tsx";
import { Side } from "./Side.tsx";
import { TalkDialogs } from "./TalkOps.tsx";
import { TalkList, useStatus } from "./TalkList.tsx";
import { TalkView } from "./TalkView.tsx";
import { clock, modeWords, nameOf, noticeText, noticeWords } from "./words.ts";

const PAGES: Record<Page, string> = { talks: "会話", permits: "あなたの番", places: "作業場所", notices: "知らせ", settings: "設定" };

export function App() {
  const { phase, why, joined, unread, server, page, picked, talks } = useView();
  const status = useStatus();
  // 狭い画面で右の欄を開いた会話。閉じても残すのは、書きかけを消さないため
  const [side, setSide] = useState<{ id: string; open: boolean } | null>(null);
  const wide = useWide();
  const sided = !!picked && side?.id === picked && side.open;
  const talk = talks.find((one) => one.id === picked);
  const yours = talks.filter((one) => !one.archived_at && status(one).yours).length;
  useEffect(() => {
    document.title = `${yours ? `(${yours}) ` : ""}Agent Commander Zeus`;
  }, [yours]);
  if (phase === "opening") return <p className="empty">開いています。</p>;
  if (phase === "locked") {
    return (
      <main className="page">
        <h1>Agent Commander Zeus</h1>
        {why && <p className="warn">{why}</p>}
        <p>このブラウザの鍵がありません。端末で <code>acz open</code> を実行すると、画面を開けます。</p>
      </main>
    );
  }
  const count: Partial<Record<Page, number>> = { permits: yours, notices: unread };
  return (
    <>
      <nav aria-label="画面">
        {(Object.keys(PAGES) as Page[]).map((name) => (
          <button key={name} aria-current={name === page ? "page" : undefined} onClick={() => go(name)}>
            {PAGES[name]}{!!count[name] && <> <b>{count[name]}</b></>}
          </button>
        ))}
        <span className={joined ? "live" : "live off"} role="status">{joined ? "つながっている" : "つながりが切れた。つなぎ直している"}</span>
      </nav>
      {server && !server.push.broker && <p className="warn">git-remote-acz が働かないので、エージェントのpushは失敗します。</p>}
      {server?.push.broker && !server.push.hook && <p className="warn">Gitのフックが働かないので、pushurl のあるリポジトリのpushを受けられません。</p>}
      {page === "talks" ? (
        <div className={picked ? `cols with-side ${sided ? "v-side" : "v-talk"}` : "cols v-list"}>
          <TalkList />
          {/* DBの世代が分かる前に出すと、分かったときに作り直され、開いた窓と書きかけが消える */}
          {picked && server ? <TalkView key={`${server.generation} ${picked}`} id={picked} onSide={() => setSide({ id: picked, open: true })} />
            : <main className="talk"><p className="empty">{picked ? "読んでいます。" : "会話を選ぶか、作ってください。"}</p></main>}
          {talk && server && (wide || side?.id === picked) && <Side key={`side ${server.generation} ${talk.id}`} talk={talk} onBack={() => setSide({ id: talk.id, open: false })} />}
        </div>
      ) : (
        <main>
          {page === "permits" && <Yours />}
          {page === "places" && <Places />}
          {page === "notices" && <Notices />}
          {page === "settings" && <Settings />}
        </main>
      )}
      {page === "talks" && talk && server && <TalkDialogs key={`${server.generation} ${talk.id}`} talk={talk} />}
    </>
  );
}

/** 利用者がすることのある会話と、答えを待っている許可。 */
function Yours() {
  const { talks } = useView();
  const status = useStatus();
  const mine = talks.filter((one) => !one.archived_at && status(one).yours);
  return (
    <>
      <section className="page">
        <h2>あなたの番の会話</h2>
        {mine.length === 0 && <p className="empty">ありません。</p>}
        {mine.map((one) => (
          <p key={one.id}><button className="link" onClick={() => pick(one.id)}>{nameOf(one)}</button> <span className="you">{status(one).words}</span></p>
        ))}
      </section>
      <Permits onTalk={() => go("talks")} />
    </>
  );
}

function Notices() {
  const { notices, talks } = useView();
  const { busy, act, said } = useAct();
  const left = notices.filter((one) => !one.read).map((one) => one.id);
  const read = (ids: string[]) => act(() => settle("/api/v1/notices/read", { notices: ids }));
  return (
    <section className="page">
      <button disabled={busy || !left.length} onClick={() => read(left)}>ここに出ているものを、すべて読んだことにする</button>
      {said}
      {notices.length === 0 && <p className="empty">知らせはありません。</p>}
      {notices.map(({ id, kind, thread, body, at, read: seen }) => (
        <div className={seen ? "card seen" : "card"} key={id}>
          <b>{noticeWords(kind)}</b>　<span className="muted">{clock(at)}</span>
          {thread && <button className="link" onClick={() => pick(thread)}>{nameOf(talks.find((one) => one.id === thread))}</button>}
          {!seen && <button disabled={busy} onClick={() => read([id])}>読んだ</button>}
          <pre>{noticeText(kind, body)}</pre>
        </div>
      ))}
    </section>
  );
}

function Settings() {
  const { server } = useView();
  const { busy, act, said } = useAct();
  if (!server) return <p className="empty">取得できていません。</p>;
  const save = (body: object) => act(() => change("PATCH", "/api/v1/settings", body));
  return (
    <section className="page">
      <p>承認モード：<Pick label="承認モード" value={server.approval_mode} from={["request_review", "default", "auto", "turbo", "full_access"]} words={modeWords} onPick={(approval_mode) => save({ approval_mode })} /></p>
      <p><label><input type="checkbox" checked={server.auto_resume} disabled={busy} onChange={(e) => save({ auto_resume: e.target.checked })} />利用上限が解けたら、自動で続ける</label></p>
      {said}
      {server.started !== "normal" && <p className="warn">{server.started === "restored" ? "控えから戻した" : "続けて落ちた"}ので、全部の会話を、確かめるまで止めています。会話ごとに外してください。</p>}
      <details>
        <summary>エージェントに渡していない環境変数　{server.withheld.length}件</summary>
        {server.withheld.map(({ name, why }) => <p className="muted" key={name}>{name}（{why}）</p>)}
      </details>
      <p className="muted">版 {server.version}</p>
    </section>
  );
}
