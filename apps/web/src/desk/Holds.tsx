// 止めている理由と、届いたか分からないもの。次にできることを、同じ帯に出す。
import { change } from "./api.ts";
import { go, useView } from "./live.ts";
import { Mark, useAct } from "./parts.tsx";
import { type Action, banner } from "./state.ts";
import type { Talk, Turn } from "./types.ts";
import { clock } from "./words.ts";

export type Choose = { to: "same" | "other" } | "actor";

export function Holds({ talk, turns, choose }: { talk: Talk; turns: Turn[]; choose: (what: Choose) => void }) {
  const { notices } = useView();
  const { busy, act, said } = useAct();
  const at = `/api/v1/threads/${talk.id}`;
  // 「何番から後」は、止めたときの知らせの文にある。新しい順
  const told = notices.find((one) => one.thread === talk.id && one.kind === "confirm_send")?.body;
  const unsure = turns.flatMap((turn) => [
    ...(turn.state === "unknown" ? [{ turn: turn.number, input: null, what: "入力" }] : []),
    ...turn.inputs.filter((one) => one.steer === "unknown").map((one) => ({ turn: turn.number, input: one.id, what: "差し込み" })),
  ]);
  const does = (action: Action) => {
    if (action.do === "release") return void act(() => change("POST", `${at}/release`, { reason: action.reason, peer: action.peer }));
    if (action.do === "workspaces") return go("places");
    choose(action.do === "actor" ? "actor" : { to: action.to });
  };
  if (!unsure.length && !talk.holds.length) return said;
  return (
    <div className="banners">
      {unsure.map(({ turn, input, what }) => {
        const settle = (resend: boolean) => () => act(() => change("POST", `${at}/resolve`, { turn, input, resend }));
        return (
          <div className="banner you" role="status" key={`${turn} ${input}`}>
            <p><strong><Mark tone="you" />届いたか分かりません。</strong>{turn}番の{what}が、CLIに届いたかを確かめられない。届いていた場合、もう一度送ると二度になる。</p>
            <button disabled={busy} onClick={settle(true)}>もう一度送る</button>
            <button disabled={busy} onClick={settle(false)}>届いたものとする</button>
          </div>
        );
      })}
      {talk.holds.map((hold) => {
        const { tone, title, detail, actions } = banner(talk, hold, (when) => clock(when), told);
        return (
          <div className={`banner ${tone}`} role="status" key={`${hold.reason} ${hold.peer}`}>
            <p><strong><Mark tone={tone} />{tone === "stop" && "止まっている："}{title}</strong>{detail}</p>
            {actions.map((action) => <button key={action.label} disabled={busy} onClick={() => does(action)}>{action.label}</button>)}
          </div>
        );
      })}
      {said}
    </div>
  );
}
