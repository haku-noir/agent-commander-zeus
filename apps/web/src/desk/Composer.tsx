// 待っている入力と、入力欄。
import { useEffect, useRef, useState } from "react";

import { change } from "./api.ts";
import { AddFiles, Chips, useAttach } from "./Attach.tsx";
import { onWipe, wave } from "./live.ts";
import { answered } from "./merge.ts";
import { staying } from "./ops.ts";
import { openOp } from "./opsParts.tsx";
import { atDesk, useAct } from "./parts.tsx";
import type { Input, Talk, Turn } from "./types.ts";
import { stoppable } from "./state.ts";
import { ABOUT_A_LETTER, inputWords } from "./words.ts";
import { visible } from "./permit.ts";

/** 待っている入力の一つ。知らせの本文は、前に届いた依頼のものなので、本文としては出さない。 */
function words({ kind, body }: Input): string {
  if (ABOUT_A_LETTER.includes(kind)) return inputWords(kind);
  return kind === "user" ? (body ?? "") : `${inputWords(kind)}：${body ?? ""}`;
}

export function Waiting({ talk, turns }: { talk: Talk; turns: Turn[] }) {
  const { busy, act, said } = useAct();
  const all = answered(turns)
    .filter((turn) => turn.state === "waiting")
    .flatMap((turn) => turn.inputs.filter((input) => !input.withdrawn).map((input) => ({ turn, input })));
  if (!all.length) return said;
  const post = (input: Input, what: string) => () => act(() => change("POST", `/api/v1/threads/${talk.id}/inputs/${input.id}/${what}`, {}));
  const when = talk.holds.length ? "止まっている理由が解けたら、この順で送る" : talk.sent !== null ? "この応答の後に送る" : "この順で送る";
  const unsure = talk.holds.some((hold) => hold.reason === "confirm_send");
  return (
    <section className="queue" aria-label="待っている入力">
      <p className="muted">待っている入力　{all.length}件（{when}）</p>
      <ol>
        {all.map(({ turn, input }, n) => (
          <li key={input.id}>
            <b>{n + 1}</b>
            <details>
              <summary>{turn.preparing && "準備中　"}{words(input)}{!!input.attachments?.length && `　添付${input.attachments.length}件：${input.attachments.map((one) => visible(one.name)).join("、")}`}</summary>
              <pre>{words(input)}</pre>
            </details>
            <button className="link" disabled={busy} onClick={post(input, "withdraw")}>取り下げる</button>
            {unsure && input.from_thread && <button disabled={busy} onClick={post(input, "withhold")}>送らずに、届けられなかったと知らせる</button>}
          </li>
        ))}
      </ol>
      {said}
    </section>
  );
}

/** 書きかけの文。札と同じで、会話ごとに覚え、切り替えても消さない */
const drafts = new Map<string, string>();
onWipe(() => drafts.clear());

export function Write({ talk, turns }: { talk: Talk; turns: Turn[] }) {
  const [text, show] = useState(() => drafts.get(talk.id) ?? "");
  const setText = (next: string) => (drafts.set(talk.id, next), show(next));
  const { busy, act, said } = useAct();
  const box = useRef<HTMLTextAreaElement>(null);
  const files = useAttach(talk.id);
  const attached = files.chips.length > 0;
  const [dropping, setDropping] = useState(false);
  // 一覧で会話を選んだら、そのまま書ける。ボタンを押した後も、欄に戻る
  const back = () => atDesk() && box.current?.focus();
  useEffect(() => void back(), []);
  const at = `/api/v1/threads/${talk.id}`;
  const answering = talk.sent !== null || turns.some((one) => one.state === "sent");
  const post = (now: boolean) => {
    back();
    return act(async () => {
      const ids = files.ids;
      // 送っている間に戻ってきても、送った文は出さない。送れなかったら、書きかけに戻す
      drafts.delete(talk.id);
      const before = wave();
      const done = await change<{ steer: string | null; why: string | null }>("POST", `${at}/inputs`, { text, now, ...(ids.length && { attachment_ids: ids }) })
        .catch((error: Error) => {
          // 送っている間に文字列を消していれば、その文かもしれないので、戻さない
          if (!drafts.get(talk.id) && wave() === before) drafts.set(talk.id, text);
          throw error;
        });
      setText("");
      files.sent(ids);
      if (done.steer === "waiting") return `差し込まず、次の応答で読む：${done.why}`;
      if (done.steer === "unsure") return "差し込んだが、渡ったか分からない";
    });
  };
  // 続きのある会話では、残った入力も一緒に送られるので、先に示す
  const send = (now: boolean) => (talk.continued_by && staying(turns).length
    ? openOp({ thread: talk.id, what: "send", now, text, files: files.chips.map((chip) => chip.file.name), go: () => void post(now) })
    : void post(now));
  if (talk.archived_at) return <p className="empty">保管した会話です。</p>;
  const ready = !busy && files.ready && (!!text.trim() || attached);
  return (
    <footer className={dropping ? "compose dropping" : "compose"}
      onDragOver={(e) => e.dataTransfer.types.includes("Files") && (e.preventDefault(), setDropping(true))}
      onDragLeave={(e) => e.currentTarget.contains(e.relatedTarget as Node) || setDropping(false)}
      onDrop={(e) => (e.preventDefault(), setDropping(false), files.add([...e.dataTransfer.files]))}>
      <textarea ref={box} aria-label="入力" placeholder="入力（Ctrl+Enterで送る）" rows={3} value={text} readOnly={busy} onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => e.key === "Enter" && e.ctrlKey && ready && send(false)}
        onPaste={(e) => e.clipboardData.files.length > 0 && (e.preventDefault(), files.add([...e.clipboardData.files]))} />
      <Chips files={files} />
      <div className="act">
        <button className="main" disabled={!ready} onClick={() => send(false)}>{answering ? "次に送る" : "送る"}</button>
        {answering && <button disabled={!ready || attached} onClick={() => send(true)}>今の応答に差し込む</button>}
        <AddFiles files={files} />
        {answering && attached && <span className="muted">添付があるので、差し込めない。次の応答で読む</span>}
        {talk.holds.some((hold) => hold.reason !== "stopped") && <span className="muted">止まっている理由が解けるまで待つ</span>}
        {stoppable(talk, turns) && <button className={answering ? "end danger" : "end"} disabled={busy} onClick={() => (back(), act(() => change("POST", `${at}/stop`, {})))}>停止</button>}
      </div>
      {said}
    </footer>
  );
}
