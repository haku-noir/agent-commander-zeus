// 応答一つ。どの文も、文字として出す。エージェントの返事は、Markdownの形にする（HTMLは解釈しない）。
import { memo, useState } from "react";

import { MarkdownBody } from "../MarkdownView.tsx";
import { ask } from "./api.ts";
import { Detail } from "./Detail.tsx";
import { useView } from "./live.ts";
import { joined, same } from "./merge.ts";
import { Fold, Mark, useAct } from "./parts.tsx";
import { Attached } from "./Attached.tsx";
import type { Event, Input, Talk, Turn } from "./types.ts";
import { ABOUT_A_LETTER, clock, inputWords, json, nameOf, toolWords, turnWords, whyWords } from "./words.ts";

/** `brief` なら、「くわしく」を出さない。 */
interface Props { talk: Talk; turn: Turn; events: Event[]; writing: string; brief?: boolean }

/** 長い会話で、変わった応答だけを描き直す。 */
export const TurnView = memo(Response, (before, after) =>
  before.turn === after.turn && before.writing === after.writing && before.talk.id === after.talk.id && same(of(before), of(after)));

const of = ({ events, turn }: Props) => events.filter((one) => one.turn === turn.number);

function Response(props: Props) {
  const { talk, turn, writing, brief } = props;
  const [open, setOpen] = useState(false);
  const [raw, setRaw] = useState(false);
  const tone = turn.state === "sent" ? "run" : turn.state === "interrupted" ? "stop" : turn.state === "unknown" ? "you" : "none";
  return (
    <article className={turn.undone ? "turn undone" : "turn"} aria-label={`${turn.number}番の応答`}>
      <p className="h">
        <b>{turn.number}</b>
        <span className={tone}><Mark tone={tone} />{turn.preparing ? "準備中" : turnWords(turn.state)}{turn.why && `：${whyWords(turn.why)}`}</span>
        {turn.actual_model && <span>{turn.actual_model}</span>}
        <time>{clock(turn.sent_at ?? turn.created_at)}</time>
        {turn.undone && <span>巻き戻した</span>}
        {!brief && <button className="link" aria-expanded={open} aria-label={`${turn.number}番をくわしく`} onClick={() => setOpen(!open)}>くわしく</button>}
      </p>
      {open && <Detail talk={talk} turn={turn} raw={raw} onRaw={setRaw} />}
      {turn.added.length > 0 && (
        <details className="added">
          <summary>ACZが添えた文（あなたの文ではありません）</summary>
          {turn.added.map((text, n) => <pre key={n}>{text}</pre>)}
        </details>
      )}
      {turn.inputs.map((input) => <Said key={input.id} talk={talk.id} input={input} />)}
      <Records talk={talk.id} lines={joined(of(props), writing)} raw={raw} />
      {turn.end_note && <p className="muted">{turn.end_note}</p>}
    </article>
  );
}

function Said({ talk, input }: { talk: string; input: Input }) {
  const { talks } = useView();
  const from = input.from_thread && input.from_thread !== talk ? talks.find((one) => one.id === input.from_thread) : null;
  const sender = input.from_thread ? (from ? `「${nameOf(from)}」` : "（消した会話）") : "";
  const who = `${inputWords(input.kind)}${sender && `　${sender}`}${input.withdrawn ? "（取り下げた）" : ""}${input.steer ? "（差し込み）" : ""}`;
  if (ABOUT_A_LETTER.includes(input.kind)) {
    return (
      <details className="added">
        <summary>{who}</summary>
        <p className="muted">下は、前に届いた依頼か質問の本文です。もう一度届いたものではありません。</p>
        <pre>{input.body}</pre>
      </details>
    );
  }
  return (
    <div className={input.kind === "user" ? "mine" : "added"}>
      <p className="who">{who}</p>
      <pre>{input.body}</pre>
      {!!input.attachments?.length && <Attached files={input.attachments} />}
    </div>
  );
}

/** 画面に出さない記録。 */
const QUIET = ["ruled", "completed", "self_began", "began_unknown", "limit", "compaction", "ask_gone", "stray", "unknown"];

/** 文章と知らせは順に出し、続けて使った道具は、1行にまとめる。 */
function Records({ talk, lines, raw }: { talk: string; lines: Event[]; raw: boolean }) {
  const groups: (Event | Event[])[] = [];
  for (const one of lines) {
    if (one.kind !== "tool_call" && !one.result) groups.push(one);
    else if (Array.isArray(groups.at(-1))) (groups.at(-1) as Event[]).push(one);
    else groups.push([one]);
  }
  return groups.map((one) => {
    if (Array.isArray(one)) return <Tools key={one[0].seq} talk={talk} all={one} />;
    if (one.kind === "agent") return <MarkdownBody key={one.seq} source={one.text ?? ""} raw={raw} />;
    if (QUIET.includes(one.kind)) return one.data?.answer === "deny" ? <p className="muted" key={one.seq}>規則が断った：{String(one.data.reason ?? "")}</p> : null;
    return one.text ? <pre className="muted" key={one.seq}>{one.data?.failed === true && "（失敗）"}{one.text}</pre> : null;
  });
}

function Tools({ talk, all }: { talk: string; all: Event[] }) {
  const calls = all.filter((one) => one.kind === "tool_call");
  return (
    <details className="tools">
      <summary>{calls.length ? toolWords(calls.map((one) => String(one.data?.name ?? ""))) : "道具の結果"}</summary>
      {all.map((one) => (one.result ? <Result key={one.seq} talk={talk} event={one} /> : <Fold key={one.seq} title={`道具：${String(one.data?.name ?? "")}`}>{json(one.data?.input)}</Fold>))}
    </details>
  );
}

function Result({ talk, event: { id, data, result } }: { talk: string; event: Event }) {
  const [whole, setWhole] = useState("");
  const { busy, act, said } = useAct();
  if (!result) return null;
  const cut = result.tail !== "" || result.size > new Blob([result.head]).size;
  return (
    <details>
      <summary>結果{data?.failed ? "（失敗）" : ""}　{result.size}バイト</summary>
      <pre>{whole || result.head}{!whole && cut && `\n…\n${result.tail}`}</pre>
      {cut && !whole && <button disabled={busy} onClick={() => act(async () => setWhole((await ask<{ text: string }>("GET", `/api/v1/threads/${talk}/results/${id}`)).text))}>全部を読む</button>}
      {said}
    </details>
  );
}
