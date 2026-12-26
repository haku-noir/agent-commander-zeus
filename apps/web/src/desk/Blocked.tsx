// 切替の窓で、送れない番号を一つずつ開いて見て、渡すものを選ぶ。
import { useState } from "react";

import { ask } from "./api.ts";
import { useAct } from "./parts.tsx";
import { type Pick, picks } from "./switching.ts";
import { TurnView } from "./Turn.tsx";
import type { Event, SwitchView, Talk, Turn } from "./types.ts";
import { sourceWords } from "./words.ts";

const NOTES: Record<Pick, string> = {
  allowed: "渡す", freed: "前の番号を渡すと決めたので、これも渡る", open: "渡さない", later: "渡らない。前の番号から順に選ぶ",
  never: "読んだものの記録が足りないので、見ても渡せない",
};

/** `busy` の間は、前の確かめの結果を出しているので、印を変えられない。 */
export function Blocked({ talk, first, now, busy, onPick }: {
  talk: Talk; first: SwitchView; now: SwitchView; busy: boolean; onPick: (turn: number, on: boolean) => void;
}) {
  return (
    <ul className="pick">
      {picks(first, now).map(({ turn, pick }) => (
        <li key={turn}>
          <label>
            <input type="checkbox" checked={pick === "allowed" || pick === "freed"} disabled={busy || (pick !== "allowed" && pick !== "open")} onChange={(e) => onPick(turn, e.target.checked)} />
            {turn}番を渡す
          </label>
          <span className="muted">{NOTES[pick]}</span>
          {first.sources.filter((one) => one.turn === turn).map((one, n) => <p className="muted" key={n}>{sourceWords(one)}</p>)}
          <Inside talk={talk} turn={turn} />
        </li>
      ))}
    </ul>
  );
}

/** 開いたときに、その番号の全部を読む。 */
function Inside({ talk, turn }: { talk: Talk; turn: number }) {
  const [found, setFound] = useState<{ turn: Turn; events: Event[] } | null>(null);
  const { busy, act, said } = useAct();
  const read = () => act(async () => {
    const events: Event[] = [];
    for (;;) {
      const page = await ask<{ turn: Turn; events: Event[]; more: boolean }>("GET", `/api/v1/threads/${talk.id}/turns/${turn}?after=${events.at(-1)?.seq ?? 0}`);
      events.push(...page.events);
      if (!page.more) return setFound({ turn: page.turn, events });
    }
  });
  return (
    <details onToggle={(e) => e.currentTarget.open && !found && !busy && void read()}>
      <summary>{turn}番の中身を開く</summary>
      {busy && <p className="muted">読んでいます。</p>}
      {said}
      {found && <div className="inside"><TurnView talk={talk} turn={found.turn} events={found.events} writing="" brief /></div>}
    </details>
  );
}
