// 設定の「使った量」。サーバーが持っている値を読むだけで、プロバイダには尋ねない。
import { useEffect, useState } from "react";

import { ask } from "./api.ts";
import { useView } from "./live.ts";
import { amount, heavy, type Total, type Usage } from "./usage.ts";
import { providerName } from "./words.ts";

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
    return talk ? talk.title ?? "題のない会話" : "一覧にない会話";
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
