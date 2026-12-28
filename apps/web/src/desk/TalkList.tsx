// 会話の一覧。「あなたの番」を上にまとめる。
import { type KeyboardEvent, useState } from "react";

import { go, pick, useView } from "./live.ts";
import { Mark } from "./parts.tsx";
import { arrange, status } from "./state.ts";
import { NewTalk } from "./NewTalk.tsx";
import { Archived } from "./TalkOps.tsx";
import type { Talk } from "./types.ts";
import { clock, nameOf, providerName, shownName } from "./words.ts";

/** 会話の行の言葉を作る。 */
export function useStatus() {
  const { approvals, seen } = useView();
  return (talk: Talk) => status(talk, approvals, seen, (at) => clock(at));
}

/** ↑↓で、行の間を移る。 */
function step(event: KeyboardEvent<HTMLElement>) {
  const by = { ArrowDown: 1, ArrowUp: -1 }[event.key];
  // 中に開いた窓の欄では、矢印は欄のもの
  if (!by || !(event.target as HTMLElement).matches("button.row, .list > input")) return;
  const rows = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("button.row")];
  const at = rows.indexOf(document.activeElement as HTMLButtonElement);
  const next = rows[at < 0 ? 0 : at + by];
  if (next) {
    event.preventDefault();
    next.focus();
  }
}

export function TalkList() {
  const { talks, listed, picked, places } = useView();
  const [narrow, setNarrow] = useState("");
  const of = useStatus();
  const groups = arrange(talks, narrow, (talk) => of(talk).yours);
  return (
    <aside className="list" aria-label="会話の一覧" onKeyDown={step}>
      <NewTalk />
      <input aria-label="題で絞る" placeholder="題で絞る" value={narrow} onChange={(e) => setNarrow(e.target.value)} />
      {!listed && <p className="empty">読んでいます。</p>}
      {listed && groups.length === 0 && <p className="empty">{narrow ? "当てはまる会話はありません。" : "会話はまだありません。"}</p>}
      {listed && places.length === 0 && <p className="empty">先に<button className="link" onClick={() => go("places")}>作業場所を登録</button>します。</p>}
      {groups.map((group) => (
        <section key={group.heading ?? ""}>
          {group.heading && <h2>{group.heading}　{group.talks.length}</h2>}
          <ul>
            {group.talks.map((talk) => {
              const { tone, words, unread } = of(talk);
              const place = shownName(places.find((one) => one.id === talk.workspace)?.name, "作業場所は取得できない");
              return (
                <li key={talk.id}>
                  <button className={unread ? "row unread" : "row"} aria-current={talk.id === picked ? "true" : undefined} onClick={() => pick(talk.id)}>
                    <span className="top"><span className="title" title={nameOf(talk)}>{nameOf(talk)}</span><time>{clock(talk.last_at ?? talk.created_at)}</time></span>
                    <span className="sub">{words && <span className={tone}><Mark tone={tone} />{words}</span>}{words && " ・ "}{place} ・ {providerName(talk.provider)}</span>
                  </button>
                </li>
              );
            })}
          </ul>
        </section>
      ))}
      <Archived narrow={narrow} />
    </aside>
  );
}
