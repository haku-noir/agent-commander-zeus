// 取り返しのつかない操作と、外へ送る操作の前に、何が起きるかを出す窓。
import { useEffect, useState } from "react";

import { ask, change } from "./api.ts";
import { Blocked } from "./Blocked.tsx";
import { useView } from "./live.ts";
import { Dialog, Pick, useAct } from "./parts.tsx";
import { chosen, sends } from "./switching.ts";
import type { SwitchView, Talk } from "./types.ts";
import { nameOf, numberWords, providerName, sourceWords, unconfirmedWords } from "./words.ts";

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

/** プロバイダの切替。送れない所があれば、そこより前で続けるか、番号を見て渡すものを選ぶ。 */
export function SwitchDialog({ talk, same, onClose }: { talk: Talk; same: boolean; onClose: () => void }) {
  const { server } = useView();
  const others = (server?.providers ?? []).filter((one) => one !== talk.provider);
  const [chosenTo, setChosenTo] = useState("");
  const to = same ? (talk.provider ?? "") : chosenTo || (others[0] ?? "");
  const name = providerName(to);
  // 番号を選ぶ前の結果と、選んだ番号で確かめた結果
  const [first, setFirst] = useState<SwitchView | null>(null);
  const [picking, setPicking] = useState(false);
  const [allow, setAllow] = useState<number[]>([]);
  const [now, setNow] = useState<{ asked: string; view: SwitchView } | null>(null);
  const [failed, setFailed] = useState("");
  const [again, setAgain] = useState(0);
  const { busy, act, said } = useAct();
  const at = `/api/v1/threads/${talk.id}/switch`;
  const look = (numbers: number[]) => ask<SwitchView>("GET", `${at}?provider=${encodeURIComponent(to)}${numbers.length ? `&allow=${numbers.join(",")}` : ""}`);
  useEffect(() => {
    let gone = false;
    setFirst(null);
    setNow(null);
    setAllow([]);
    setPicking(false);
    setFailed("");
    if (to) look([]).then((view) => gone || setFirst(view), (error: Error) => gone || setFailed(error.message));
    return () => void (gone = true);
  }, [at, to, again, talk.answered_at]);
  const asked = picking ? allow.join(",") : "";
  useEffect(() => {
    let gone = false;
    if (first && asked) look(asked.split(",").map(Number)).then((view) => gone || setNow({ asked, view }), (error: Error) => gone || setFailed(error.message));
    return () => void (gone = true);
  }, [first, asked]);
  // 押すと送るのは、今の印で確かめた結果だけ
  const found = !asked ? first : now?.asked === asked ? now.view : null;
  const shown = found ?? now?.view ?? first;
  const answering = talk.sent !== null;
  const cut = !!found && found.blocked.length > 0;
  const answer = () => act(async () => {
    await change("POST", at, { provider: to, check: found!.check, answer: cut ? "cut" : "go", allow: found!.allow });
    onClose();
  });
  const can = !!first && first.blocked.some((turn) => !first.unverified.includes(turn));
  const button = () => {
    if (!found) return "確かめている";
    const allowed = found.allow.length ? `${numberWords(found.allow)}を許して、` : "";
    const range = !cut ? "" : found.until ? `${found.until}番までで` : "これまでの応答を渡さずに";
    if (same) return `${allowed}${range || "このまま"}続ける`;
    return `${allowed}${range ? `${range}、` : ""}${name}に替える`;
  };
  return (
    <Dialog title={same ? "送る範囲を選び直す" : "プロバイダを替える"} onClose={onClose}>
      {!same && (others.length ? (
        <p>替える先　<Pick label="替える先" value={to} from={others} words={providerName} onPick={setChosenTo} /></p>
      ) : <p>替えられるプロバイダがありません。</p>)}
      {to && !first && !failed && <p className="muted">確かめています。</p>}
      {failed && <p className="said" role="status">確かめられない：{failed}</p>}
      {shown?.pending && <p>公開範囲を確認中です。確認が終わるまで切り替えられません。</p>}
      {shown?.thread_denied && <p>この会話は、{name}に送れません。</p>}
      {shown?.unconfirmed.map((one) => <p className="stop" key={one.product}>{unconfirmedWords(one)}</p>)}
      {first && shown && !shown.pending && !shown.thread_denied && (first.blocked.length > 0 ? (
        <>
          <p>{first.first_blocked}番から後に、{name}に{first.unverified.includes(first.first_blocked!) ? "送ってよいか確かめられない" : "送れない"}内容があります。</p>
          <ul>
            {first.sources.map((one, n) => <li key={n}>{sourceWords(one)}</li>)}
          </ul>
          {shown.files.length > 0 && <p className="muted">この間に変わったファイル：{shown.files.slice(0, 5).join("、")}{shown.files.length > 5 && `（ほか${shown.files.length - 5}件）`}。書き写されていれば、{name}が開いて読めます。</p>}
          {shown.outside && <p className="muted">作業場所の外のファイルも変わりました。</p>}
          {can && (
            <fieldset>
              <label><input type="radio" name="how" checked={!picking} onChange={() => setPicking(false)} />{first.until ? `${first.until}番までと、その時点の現在地だけで続ける` : "これまでの応答を渡さずに続ける"}（推奨）</label>
              <label><input type="radio" name="how" checked={picking} onChange={() => setPicking(true)} />番号を見て、渡すものを選ぶ</label>
            </fieldset>
          )}
          {picking && <Blocked talk={talk} first={first} now={shown} busy={!found} onPick={(turn, on) => setAllow(chosen(first.blocked, allow, turn, on))} />}
          {found && found.allow.length > 0 && <p><strong>許す番号：{numberWords(found.allow)}</strong></p>}
          {found && <p>{sends(found, name)}渡すのは、入力と返事の文章（道具は使った回数だけ）と、その範囲の現在地です。</p>}
          {found && found.leave_out.length > 0 && found.blocked.length === 0 && <p className="muted">前に外した応答は、渡しません。</p>}
          <p className="bad">一度{name}に送った内容は、取り消せません。</p>
        </>
      ) : (
        <>
          <p>{same ? "今の会話は、このまま送れます。" : `これまでの会話を、${name}に渡して続けます。`}</p>
          {shown.leave_out.length > 0 && <p className="muted">前に外した応答は、渡しません。</p>}
          {!same && <p className="bad">一度{name}に送った内容は、取り消せません。</p>}
        </>
      ))}
      {answering && <p>応答中は替えられません。終わるのを待つか、停止してください。</p>}
      {said}
      <div className="foot">
        <button data-first onClick={onClose}>やめる</button>
        {(failed || said || shown?.pending) && <button onClick={() => setAgain(again + 1)}>確かめ直す</button>}
        {shown && !shown.pending && !shown.thread_denied && <button className="main" disabled={busy || answering || !found} onClick={answer}>{button()}</button>}
      </div>
    </Dialog>
  );
}
