// 「あなたの番」のWMHとKBPの分。製品ごとに読み、取得できないことと、ないことを分けて出す。
import { useEffect, useState } from "react";

import { Judge } from "./Judge.tsx";
import { Missing } from "./Missing.tsx";
import { Cause } from "./Products.tsx";
import { missingFor } from "./missing.ts";
import { type Inbox, PRODUCT_NAMES, PRODUCTS, type Product, type Turn, decisionWords, heldBy, latestFor, oldestTurns, turnKey, turnWords } from "./inbox.ts";
import { reread, useView } from "./live.ts";
import { visible } from "./permit.ts";
import { ownFirst, ownWords } from "./proxy.ts";
import { Lingering } from "./steady.tsx";
import { clock, time } from "./words.ts";
import "./inbox.css";

const flags = (turn: Turn) => [
  turn.person_only && "あなただけが決められる", turn.target_changed && "対象が新しい版になった", turn.kind !== "proxy_review" && turn.own_result && "実行した本人の記録",
  turn.old_version && "報告は古い版のもの", turn.why_text,
].filter(Boolean).join("　");

export function Outside({ held }: { held: boolean }) {
  const { inbox, server } = useView();
  // 開くたびに、今の一覧を読む
  useEffect(() => void (reread.inbox(), reread.decisions()), []);
  return <>{PRODUCTS.filter((product) => server?.connected[product]).map((product) => <Turns key={product} product={product} inbox={inbox} held={held} />)}</>;
}

function Turns({ product, inbox, held }: { product: Product; inbox: Inbox; held: boolean }) {
  const { decided, server } = useView();
  /** 開いている欄。一覧から消えても、閉じるまで残す */
  const [opened, setOpened] = useState<Record<string, Turn>>({});
  const read = inbox[product];
  const name = PRODUCT_NAMES[product];
  /** ここで送り直すか、送らないと決めたもの。結果を見て閉じるまで残す */
  const [handled, setHandled] = useState<string[]>([]);
  const lost = [...missingFor(decided, product), ...decided.filter((one) => handled.includes(one.op) && one.state !== "missing" && one.product === product)];
  if (read?.state === "unlinked") return null;
  const items = read?.items ?? [];
  const now = new Map(items.map((turn) => [turnKey(turn), turn]));
  const kept = Object.entries(opened).filter(([key]) => !now.has(key)).map(([, turn]) => turn);
  const rows = ownFirst(oldestTurns([...items, ...kept])).map((turn) => ({ key: turnKey(turn), item: turn }));
  const toggle = (key: string, turn: Turn) => {
    const { [key]: was, ...rest } = opened;
    setOpened(was ? rest : { ...opened, [key]: turn });
  };
  return (
    <section aria-label={`${name}の判断`}>
      <h2>{name}の判断</h2>
      {!read && <p className="muted">{name}を読んでいる。</p>}
      {lost.map((one) => (
        <Missing key={one.op} decision={one} onHandle={() => setHandled((all) => [...all, one.op])} onClose={() => setHandled((all) => all.filter((op) => op !== one.op))} />
      ))}
      {read?.state === "read" && !items.length && !lost.length && <p className="muted">{name}で、決めることはありません。</p>}
      {read?.state === "unavailable" && <p className="warn">{name}を取得できない：{read.why}　<button onClick={() => reread.inbox()}>もう一度読む</button></p>}
      {/* 読み直しが残っていれば、一覧が読めても、続きを行う所を出す */}
      {(read?.state === "unavailable" || (product === "kbp" && server?.kbp_unsearched)) && <Cause name={product} after={reread.inbox} />}
      {read?.state === "unavailable" && read.last && (
        <div className="card old">
          <p className="muted">{time(read.last.at)}に読めた一覧。古いので、ここからは判断できない。</p>
          <ul>{read.last.items.map((turn) => <li key={turnKey(turn)}>{turnWords(turn.kind)}：{visible(turn.title)}</li>)}</ul>
          {!read.last.items.length && <p className="muted">その時は、なかった。</p>}
        </div>
      )}
      <Lingering held={held} of={rows}>
        {(turn, gone) => {
          const key = turnKey(turn);
          const current = now.get(key) ?? null;
          const shown = current ?? turn;
          const last = latestFor(decided, turn.ref, turn.record);
          const why = read?.state !== "read" ? `${name}を取得できないので、今は判断できない` : heldBy(read.sending, turn.ref);
          return (
            <div className="card turn" role="group" aria-label={visible(shown.title)}>
              <p className="head">
                <span className="tag">{turnWords(shown.kind)}</span>
                <button className="link" aria-expanded={!!opened[key]} disabled={gone || read?.state !== "read" && !opened[key]} onClick={() => toggle(key, shown)}>{visible(shown.title)}</button>
                <span className="muted">{clock(shown.since)}から</span>
              </p>
              {shown.summary && <p className="muted">{visible(shown.summary)}</p>}
              {ownWords(shown) && shown.kind === "proxy_review" && <p className="warn"><b>{ownWords(shown)}</b></p>}
              {flags(shown) && <p className="muted">{flags(shown)}</p>}
              {last && <p className={last.state === "done" ? "muted" : "warn"} role="status">前に送った判断　{decisionWords(last)}</p>}
              {last?.warnings?.map((one, n) => <p className="warn" key={n}>{visible(one.message)}{one.next && `　直す操作：${visible(one.next)}`}</p>)}
              {!!opened[key] && <Judge turn={opened[key]} now={current} held={why} />}
              {!!opened[key] && !current && <button onClick={() => toggle(key, turn)}>閉じる</button>}
            </div>
          );
        }}
      </Lingering>
    </section>
  );
}
