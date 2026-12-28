// 応答の「くわしく」から行う、巻き戻しと分岐。どちらも、行う前に、起きることを数と名前で出す。
import { useEffect, useState } from "react";

import { ask, change } from "./api.ts";
import { type Wrote, writtenWords } from "./erasing.ts";
import { open, useView } from "./live.ts";
import { type ForkShown, LETTERS, type Moved, type RewindShown, leftWords, ranges } from "./ops.ts";
import { OpDialog, Part, openOp, useLook, useOp } from "./opsParts.tsx";
import { Mark, Pick } from "./parts.tsx";
import { visible } from "./permit.ts";
import type { Talk, Turn } from "./types.ts";
import { inputWords, kindWords, nameOf, sendWords, shownName } from "./words.ts";

export function TurnOps({ thread, turn }: { thread: string; turn: Turn }) {
  const { talks } = useView();
  const talk = talks.find((one) => one.id === thread);
  if (!talk || turn.undone || (turn.state !== "completed" && turn.state !== "interrupted")) return null;
  return (
    <p className="turn-ops">
      {!talk.archived_at && !talk.continued_by && <button onClick={() => openOp({ thread, what: "rewind", turn: turn.number })}>この番より後を巻き戻す…</button>}
      <button onClick={() => openOp({ thread, what: "fork", turn: turn.number })}>この番まで分ける…</button>
    </p>
  );
}

const upper = (names: string[]) => names.map((one) => one.toUpperCase()).join("と");

export function RewindDialog({ talk, to, onClose }: { talk: Talk; to: number; onClose: () => void }) {
  const { talks } = useView();
  const at = `/api/v1/threads/${talk.id}/rewind`;
  const { found, failed, reload } = useLook<RewindShown>(`${at}?to=${to}`);
  // 取り消す番号から後で、WMHとKBPに書いたもの。製品を呼ぶので、別に読む
  const wrote = useLook<{ products: Wrote[] }>(`/api/v1/threads/${talk.id}/wrote?from=${to + 1}`);
  const { busy, act, said, clear } = useOp();
  const written = wrote.failed
    ? [`WMHとKBPに書いたものは取得できない（${wrote.failed}）。あるかは分からない`]
    : writtenWords(wrote.found?.products ?? []);
  const reading = !wrote.found && !wrote.failed;
  const named = (id: string) => `「${nameOf(talks.find((one) => one.id === id))}」`;
  const input = (one: Moved) => (
    <>
      {one.kind === "user" ? "あなたの入力" : inputWords(one.kind)}{one.peer && `　${named(one.peer)}`}
      {one.text ? <span className="op-quote">{one.text}</span> : one.kind === "user" && <span className="muted">（本文は読み込んでいない）</span>}
    </>
  );
  const count = found?.seen.turns.length ?? 0;
  const go = () => act(async () => {
    await change("POST", at, { to, seen: found!.seen });
    onClose();
  });
  const note = (one: RewindShown["note"]) => (one.version ? `第${one.version}版（${one.items}件）` : "なし");
  return (
    <OpDialog title={`${to}番より後を巻き戻しますか`} onClose={onClose} said={said}
      more={(failed || said || wrote.failed) && <button onClick={() => (clear(), reload(), wrote.reload())}>読み直す</button>}
      ok={count > 0 && <button className="danger" disabled={busy || reading} onClick={go}>{found!.background ? "裏の処理を失い、" : ""}{count}件を取り消して、会話を止める</button>}>
      {!found && !failed && <p className="muted">確かめています。</p>}
      {failed && <p className="said" role="status">巻き戻せない：{failed}</p>}
      {found && count === 0 && <p>この番より後の応答はありません。</p>}
      {found && count > 0 && (
        <>
          <p>「{nameOf(talk)}」の<strong>{ranges(found.seen.turns)}（{count}件）</strong>の応答を取り消します。会話は「停止した」で止まり、再開するか次に入力するまで、何も送りません。</p>
          <Part title="戻らないもの" all={[
            found.kept.files.length > 0 && (
              <>変わったファイル {found.kept.files.length}件<span className="op-quote">{found.kept.files.map((path) => (path === ".." ? "作業場所の外" : path)).join("\n")}</span></>
            ),
            ...found.kept.pushes.map((one) => `送ったpush：${one.remote}（${sendWords(one.state)}）`),
            ...found.kept.started.map((id) => `起動した会話：${named(id)}`),
            ...found.kept.received.map((one) => `${named(one.thread)}が受け取ったもの ${one.count}件`),
            ...written,
          ]} />
          {reading && <p className="muted" role="status">WMHとKBPに書いたものを確かめています。</p>}
          {written.length > 0 && <p className="muted">巻き戻しても、WMHとKBPに書いたものは残ります。</p>}
          {found.background && <p className="bad">{found.background}。</p>}
          <Part title="取り下げるもの" all={[
            ...found.withdrawn.map(input),
            ...found.called_off.map((one) => `${one.peer ? `${named(one.peer)}への` : ""}${LETTERS[one.kind] ?? "送ったもの"}（相手はまだ読んでいない）`),
            ...Object.entries(found.approvals).map(([kind, many]) => `${kindWords(kind)}の答え待ち ${many}件`),
          ]} />
          <Part title="もう一度届くもの" all={found.again.map(input)} />
          <Part title="そのほか" all={[
            found.replies_waiting > 0 && `取り消す応答で頼んだことへの返事 ${found.replies_waiting}件は、待ちに残る（待っている入力から取り下げられる）`,
            found.awaited > 0 && `WMHとKBPの答え待ち ${found.awaited}件は、巻き戻した後も届く`,
            found.note.version === found.note_after.version ? `現在地は変わらない（${note(found.note)}）` : `現在地：${note(found.note)} → ${note(found.note_after)}`,
          ]} />
        </>
      )}
    </OpDialog>
  );
}

export function ForkDialog({ talk, at, onClose }: { talk: Talk; at: number; onClose: () => void }) {
  const { places, server } = useView();
  const path = `/api/v1/threads/${talk.id}/fork`;
  const { found, failed, reload } = useLook<ForkShown>(`${path}?at=${at}`);
  const { busy, act, said, clear } = useOp();
  const connected = !!server?.connected.wmh;
  const [seat, setSeat] = useState({ actor: "new", name: "" });
  const [usual, setUsual] = useState("");
  useEffect(() => {
    if (connected) ask<{ name: string | null }>("GET", `/api/v1/actors?profile=${talk.profile}`).then((read) => setUsual(read.name ?? ""), () => undefined);
  }, [connected, talk.profile]);
  const go = () => act(async () => {
    const actor = !connected ? {} : { actor: seat.actor, ...(seat.actor === "new" && seat.name.trim() ? { actor_name: seat.name } : {}) };
    const made = await change<{ thread: string }>("POST", path, { at, ...actor });
    onClose();
    await open(made.thread);
  });
  const place = shownName(places.find((one) => one.id === found?.workspace)?.name, "名前は取得できない");
  return (
    <OpDialog title={`${at}番まで写して、会話を分けますか`} onClose={onClose} said={said}
      more={(failed || said) && <button onClick={() => (clear(), reload())}>読み直す</button>}
      ok={found && <button className="main" disabled={busy} onClick={go}>分けて開く</button>}>
      {!found && !failed && <p className="muted">確かめています。</p>}
      {failed && <p className="said" role="status">分けられない：{failed}</p>}
      {found && (
        <>
          <p>「{nameOf(talk)}」の{found.at}番までの応答（{found.turns}件）を写して、新しい会話を作ります。元の会話は変わりません。</p>
          <p className="stop"><Mark tone="stop" />作業フォルダ「{place}」は分かれません。両方の会話を動かすと、互いの変更が混ざります。</p>
          <p>題、その番の時点の現在地、「送ってよい先」は写します。</p>
          {connected && (
            <div className="field">
              <label>担当</label>
              <Pick label="担当" value={seat.actor} from={["new", "none"]} words={(one) => (one === "new" ? "新しい担当" : "担当なし")} onPick={(actor) => setSeat({ ...seat, actor })} />
              {seat.actor === "new" && <><label>担当の名前</label><input aria-label="担当の名前" placeholder={visible(usual)} value={seat.name} onChange={(e) => setSeat({ ...seat, name: e.target.value })} /></>}
            </div>
          )}
          <Part title="写さないもの（元の会話にある数）" all={leftWords(found.left, talk.actor?.name ?? null)} />
          {found.products.length > 0 && <p className="muted">{upper(found.products)}に書いたものは、分かれません。</p>}
        </>
      )}
    </OpDialog>
  );
}
