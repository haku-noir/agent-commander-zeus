// 取り返しのつかない操作と、外へ送る操作の前に、何が起きるかを出す窓。
import { useEffect, useState } from "react";

import { ask, change } from "./api.ts";
import { useView } from "./live.ts";
import { Dialog, Pick, useAct } from "./parts.tsx";
import type { SwitchView, Talk } from "./types.ts";
import { inputWords, nameOf, providerName } from "./words.ts";

export function CloseDialog({ talk, onClose }: { talk: Talk; onClose: () => void }) {
  const { busy, act, said } = useAct();
  const { kept, running } = talk.link ?? {};
  const count = running === null || running === undefined ? "（数は取得できない）" : ` ${running}件`;
  const [lost, does] =
    kept === "working" ? [`裏で動いている処理${count}`, running ? `処理${running}件を止めて閉じる` : "裏の処理を止めて閉じる"]
    : kept === "booked" ? ["後で始める予約", "予約を失って閉じる"]
    : kept === "unknown" ? ["残っているかもしれない裏の処理", "失われてもよいので閉じる"]
    // 窓を出している間に、終わった
    : ["今はない", "閉じる"];
  const close = () => act(async () => {
    await change("POST", `/api/v1/threads/${talk.id}/close`, {});
    onClose();
  });
  return (
    <Dialog title="このCLIを閉じますか" onClose={onClose}>
      <p>「{nameOf(talk)}」の{providerName(talk.provider)}のCLIを閉じます。</p>
      <p className="bad">失われるもの：{lost}</p>
      <p className="muted">会話は残ります。次の入力で、同じ会話の続きから開き直します。</p>
      {said}
      <div className="foot">
        <button data-first onClick={onClose}>やめる</button>
        <button className="danger" disabled={busy} onClick={close}>{does}</button>
      </div>
    </Dialog>
  );
}

/** プロバイダの切替。送れない所があれば、そこより前で続ける。番号ごとに選ぶ窓は、まだない。 */
export function SwitchDialog({ talk, same, onClose }: { talk: Talk; same: boolean; onClose: () => void }) {
  const { server } = useView();
  const others = (server?.providers ?? []).filter((one) => one !== talk.provider);
  const [chosen, setChosen] = useState("");
  const to = same ? (talk.provider ?? "") : chosen || (others[0] ?? "");
  const name = providerName(to);
  const [found, setFound] = useState<SwitchView | null>(null);
  const [failed, setFailed] = useState("");
  const [again, setAgain] = useState(0);
  const { busy, act, said } = useAct();
  const at = `/api/v1/threads/${talk.id}/switch`;
  useEffect(() => {
    let gone = false;
    setFound(null);
    setFailed("");
    if (to) ask<SwitchView>("GET", `${at}?provider=${encodeURIComponent(to)}`).then((view) => gone || setFound(view), (error: Error) => gone || setFailed(error.message));
    return () => void (gone = true);
  }, [at, to, again, talk.answered_at]);
  const answering = talk.sent !== null;
  const answer = (how: "go" | "cut") => () => act(async () => {
    await change("POST", at, { provider: to, check: found!.check, answer: how, allow: [] });
    onClose();
  });
  const cut = !!found && found.blocked.length > 0;
  return (
    <Dialog title={same ? "送る範囲を選び直す" : "プロバイダを替える"} onClose={onClose}>
      {!same && (others.length ? (
        <p>替える先　<Pick label="替える先" value={to} from={others} words={providerName} onPick={setChosen} /></p>
      ) : <p>替えられるプロバイダがありません。</p>)}
      {to && !found && !failed && <p className="muted">確かめています。</p>}
      {failed && <p className="said" role="status">確かめられない：{failed}</p>}
      {found?.thread_denied && <p>この会話は、{name}に送れません。</p>}
      {found && !found.thread_denied && (cut ? (
        <>
          <p>{found.first_blocked}番から後に、{name}に送ってよいか確かめられない内容があります。</p>
          <ul>
            {found.sources.map((one, n) => <li key={n}>{one.turn}番　{one.kind ? `${inputWords(one.kind)}「${one.title}」` : `渡した「${one.title}」`}</li>)}
          </ul>
          {found.files.length > 0 && <p className="muted">この間に変わったファイル：{found.files.slice(0, 5).join("、")}{found.files.length > 5 && `（ほか${found.files.length - 5}件）`}。書き写されていれば、{name}が開いて読めます。</p>}
          {found.outside && <p className="muted">作業場所の外のファイルも変わりました。</p>}
          <p className="bad">一度{name}に送った内容は、取り消せません。</p>
        </>
      ) : (
        <>
          <p>{same ? "今の会話は、このまま送れます。" : `これまでの会話を、${name}に渡して続けます。`}</p>
          {found.leave_out.length > 0 && <p className="muted">前に外した応答は、渡しません。</p>}
          {!same && <p className="bad">一度{name}に送った内容は、取り消せません。</p>}
        </>
      ))}
      {answering && <p>応答中は替えられません。終わるのを待つか、停止してください。</p>}
      {said}
      <div className="foot">
        <button data-first onClick={onClose}>やめる</button>
        {(failed || said) && <button onClick={() => setAgain(again + 1)}>確かめ直す</button>}
        {found && !found.thread_denied && (
          <button className="main" disabled={busy || answering} onClick={answer(cut ? "cut" : "go")}>
            {cut
              ? `${found.until ? `${found.until}番までで` : "これまでの応答を渡さずに"}${same ? "続ける" : `、${name}に替える`}`
              : same ? "このまま続ける" : `${name}に替える`}
          </button>
        )}
      </div>
    </Dialog>
  );
}
