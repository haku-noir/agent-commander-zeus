// 設定の「残り枠」と「使った量」。どちらもサーバーが持っている値を読むだけで、プロバイダには尋ねない。
import { useEffect, useState } from "react";

import { ask } from "./api.ts";
import { useView } from "./live.ts";
import { visible } from "./permit.ts";
import { amount, heavy, leftWords, type Quota, spanWords, type Total, type Usage } from "./usage.ts";
import { providerName, time } from "./words.ts";

/** 日ごとを、初めから出す数 */
const DAYS = 14;

export function UsedAmounts() {
  const { talks } = useView();
  const [read, setRead] = useState<Usage | null>(null);
  const [failed, setFailed] = useState("");
  const [again, setAgain] = useState(0);
  // 応答が終わると増える
  const answered = talks.map((one) => one.answered_at).join();
  useEffect(() => {
    let gone = false;
    ask<Usage>("GET", "/api/v1/usage").then(
      (found) => gone || (setRead(found), setFailed("")),
      (error: Error) => gone || setFailed(error.message),
    );
    return () => void (gone = true);
  }, [answered, again]);
  const title = (thread: string) => {
    const talk = talks.find((one) => one.id === thread);
    return talk ? visible(talk.title ?? "題のない会話") : "一覧にない会話";
  };
  const days = [...(read?.days ?? [])].reverse().map((one) => ({ ...one, name: one.day }));
  const unknown = read?.providers.reduce((sum, one) => sum + one.unknown, 0) ?? 0;
  return (
    <section aria-label="使った量">
      <h2>使った量</h2>
      {failed && <p className="warn">取得できない：{failed} <button onClick={() => setAgain((n) => n + 1)}>もう一度読む</button></p>}
      {!read && !failed && <p className="muted">読んでいる。</p>}
      {read && (read.providers.length ? (
        <>
          {!!unknown && <p className="warn">{unknown}件の応答は、数が分からない。合計は、分かる分だけ。</p>}
          <Table caption="プロバイダごと" head="プロバイダ" rows={read.providers.map((one) => ({ ...one, name: providerName(one.provider) }))} />
          <Table caption="日ごと" head="日" rows={days.slice(0, DAYS)} />
          {days.length > DAYS && <details><summary>前の日（{days.length - DAYS}日）</summary><Table caption="前の日" head="日" rows={days.slice(DAYS)} /></details>}
          <details>
            <summary>会話ごと（{read.threads.length}件。消した会話は入らない）</summary>
            <Table caption="会話ごと" head="会話" rows={heavy(read.threads).map((one) => ({ ...one, name: title(one.thread), key: one.thread }))} />
          </details>
        </>
      ) : <p className="muted">まだ応答がない。</p>)}
    </section>
  );
}

function Table({ caption, head, rows }: { caption: string; head: string; rows: (Total & { name: string; key?: string })[] }) {
  return (
    <div className="scroll">
      <table aria-label={caption}>
        <thead>
          <tr><th>{head}</th><th>応答</th><th>数が分からない応答</th><th>入力</th><th>キャッシュ</th><th>出力</th></tr>
        </thead>
        <tbody>
          {rows.map((one) => (
            <tr key={one.key ?? one.name}>
              <th>{one.name}</th>
              <td>{one.responses}</td>
              <td>{one.unknown}</td>
              <td>{amount(one.input_tokens, one.unknown)}</td>
              <td>{amount(one.cached_tokens, one.unknown)}</td>
              <td>{amount(one.output_tokens, one.unknown)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** 利用枠の、最後に知らされた値。知らされていないものは、残っていると読めないようにする */
export function QuotaLeft() {
  const { talks, server } = useView();
  const [read, setRead] = useState<Quota | null>(null);
  const [failed, setFailed] = useState("");
  const [again, setAgain] = useState(0);
  // 応答が終わったときと、上限で止まったときに、新しい値が来ている
  const told = talks.map((one) => `${one.answered_at} ${one.holds.length}`).join();
  useEffect(() => {
    let gone = false;
    ask<Quota>("GET", "/api/v1/quota").then(
      (found) => gone || (setRead(found), setFailed("")),
      (error: Error) => gone || setFailed(error.message),
    );
    return () => void (gone = true);
  }, [told, again]);
  const names = [...new Set([...(server?.providers ?? []), ...(read?.providers.map((one) => one.provider) ?? [])])];
  return (
    <section aria-label="残り枠">
      <h2>残り枠<button className="link" onClick={() => setAgain((n) => n + 1)}>残り枠を読み直す</button></h2>
      <p className="muted">プロバイダが応答の中で知らせた値。サーバーを起動し直すと、次に知らされるまで空になる。</p>
      {failed && <p className="warn">取得できない：{failed}</p>}
      {!read && !failed && <p className="muted">読んでいる。</p>}
      {read && (
        <ul>
          {names.flatMap((name) => {
            const windows = read.providers.find((one) => one.provider === name)?.windows ?? [];
            if (!windows.length) return [<li key={name}>{providerName(name)}：まだ知らされていない</li>];
            return windows.map((one) => (
              <li key={`${name} ${one.label}`}>
                {providerName(name)}　{visible(one.label)}（{spanWords(one.window_mins)}）：{leftWords(one, Date.now())}
                {one.resets_at ? `　戻る時刻 ${time(one.resets_at)}` : "　戻る時刻は分からない"}
                <span className="muted">　{one.seen_at ? `${time(one.seen_at)}に知らされた` : "いつの値かは分からない"}</span>
              </li>
            ));
          })}
        </ul>
      )}
    </section>
  );
}
