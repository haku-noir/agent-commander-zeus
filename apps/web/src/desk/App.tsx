// 画面の枠。上の帯で、画面を選ぶ。
import { Fragment, useEffect, useState } from "react";

import { EnterNumber } from "./EnterNumber.tsx";
import { PRODUCTS, turnCount } from "./inbox.ts";
import { missingFor } from "./missing.ts";
import { type Page, go, seeWiped, useView } from "./live.ts";
import { Notices } from "./Notices.tsx";
import { Peeked } from "./Peek.tsx";
import { DataPlace } from "./setup/DataPlace.tsx";
import { useWizard, Wizard } from "./setup/Wizard.tsx";
import { useWide } from "./parts.tsx";
import { Jobs } from "./Jobs.tsx";
import { Places } from "./Places.tsx";
import { RequestsPage } from "./Requests.tsx";
import { Settings } from "./Settings.tsx";
import { Side } from "./Side.tsx";
import { TalkDialogs } from "./TalkOps.tsx";
import { TalkList, useStatus } from "./TalkList.tsx";
import { TalkView } from "./TalkView.tsx";
import { WipeDialog } from "./Wipe.tsx";
import { Yours } from "./Yours.tsx";

const PAGES: Record<Page, string> = { talks: "会話", permits: "あなたの番", requests: "担当と依頼", jobs: "仕事", places: "作業場所", notices: "知らせ", settings: "設定" };

export function App() {
  const { phase, why, joined, unread, server, page, picked, talks, inbox, decided, wave, wiped } = useView();
  const status = useStatus();
  // 狭い画面で右の欄を開いた会話。閉じても残すのは、書きかけを消さないため
  const [side, setSide] = useState<{ id: string; open: boolean } | null>(null);
  const wide = useWide();
  const wizard = useWizard();
  const sided = !!picked && side?.id === picked && side.open;
  const talk = talks.find((one) => one.id === picked);
  const lost = PRODUCTS.reduce((sum, product) => sum + (server?.connected[product] ? missingFor(decided, product).length : 0), 0);
  const yours = turnCount(lost + talks.filter((one) => !one.archived_at && status(one).yours).length, inbox, server?.connected ?? {});
  useEffect(() => {
    document.title = `${yours ? `(${yours}) ` : ""}Agent Commander Zeus`;
  }, [yours]);
  if (phase === "opening") return <p className="empty">開いています。</p>;
  if (phase === "setup") return <DataPlace />;
  if (phase === "locked") {
    return (
      <main className="page">
        <h1>Agent Commander Zeus</h1>
        {why && <p className="warn">{why}</p>}
        <p>このブラウザの鍵がありません。端末で <code>acz open</code> を実行すると、画面を開けます。</p>
        <EnterNumber />
      </main>
    );
  }
  if (wizard.open) return <Wizard onClose={wizard.close} />;
  const count: Partial<Record<Page, number | string>> = { permits: yours, notices: unread };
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
      {wiped && <p className="warn" role="status">秘密を消したか、控えから戻したので、画面を読み直しました。入力欄の書きかけと、添えかけのファイルの札も消しました。<button onClick={seeWiped}>知らせを閉じる</button></p>}
      {/* 消したか、控えから戻したら、部品が持っている前の写しも捨てる */}
      <Fragment key={wave}>
      {page === "talks" ? (
        <div className={picked ? `cols with-side ${sided ? "v-side" : "v-talk"}` : "cols v-list"}>
          <TalkList />
          {/* サーバーの様子が分かる前に出すと、読み直しで作り直されたときに、開いた窓が閉じる */}
          {picked && server ? <TalkView key={picked} id={picked} onSide={() => setSide({ id: picked, open: true })} />
            : <main className="talk"><p className="empty">{picked ? "読んでいます。" : "会話を選ぶか、作ってください。"}</p></main>}
          {talk && server && (wide || side?.id === picked) && <Side key={`side ${talk.id}`} talk={talk} onBack={() => setSide({ id: talk.id, open: false })} />}
        </div>
      ) : (
        <main>
          {page === "permits" && <Yours />}
          {page === "requests" && <RequestsPage />}
          {page === "jobs" && <Jobs />}
          {page === "places" && <Places />}
          {page === "notices" && <Notices />}
          {page === "settings" && <Settings />}
        </main>
      )}
      {page === "talks" && talk && server && <TalkDialogs key={talk.id} talk={talk} />}
      <Peeked />
      </Fragment>
      {/* 消している窓は、読み直しても閉じない。文字列は、消し始めたら窓が捨てる */}
      {server && <WipeDialog key={server.generation} />}
    </>
  );
}
