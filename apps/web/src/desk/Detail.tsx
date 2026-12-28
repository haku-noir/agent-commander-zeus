// 応答一つの「くわしく」。時刻、使った量、変わったファイル、渡したものと省いたもの。分からない値は、そう書く。
import { useEffect, useState } from "react";

import { ask } from "./api.ts";
import { type Line, size, sorted } from "./given.ts";
import { useView } from "./live.ts";
import { PeekButton } from "./Peek.tsx";
import { TurnOps } from "./TurnOps.tsx";
import type { Talk, Turn, TurnDetail } from "./types.ts";
import { nameOf, providerName, time } from "./words.ts";

const count = (value: number | null) => (value === null ? "取得できない" : value.toLocaleString("ja-JP"));
const at = (when: string | null, none: string) => (when ? time(when) : none);

export function Detail({ talk, turn, raw, onRaw }: { talk: Talk; turn: Turn; raw: boolean; onRaw: (raw: boolean) => void }) {
  const { talks } = useView();
  const [found, setFound] = useState<TurnDetail | null>(null);
  const [failed, setFailed] = useState("");
  useEffect(() => {
    let gone = false;
    setFailed("");
    ask<TurnDetail>("GET", `/api/v1/threads/${talk.id}/turns/${turn.number}/given`).then(
      (read) => gone || setFound(read),
      (error: Error) => gone || setFailed(error.message),
    );
    return () => void (gone = true);
  }, [talk.id, turn.number, turn.state, turn.ended_at]);
  const parts = found && sorted(found.items, talk.id, (id) => nameOf(talks.find((one) => one.id === id)));
  return (
    <div className="detail">
      <dl>
        <dt>送った時刻</dt>
        <dd>{at(turn.sent_at, "まだ送っていない")}{turn.sent_at && `（${turn.received_at ? `受け取りを確認 ${time(turn.received_at)}` : "受け取りは未確認"}）`}</dd>
        <dt>終わった時刻</dt>
        <dd>{at(turn.ended_at, "まだ終わっていない")}</dd>
        <dt>モデル</dt>
        <dd>{turn.actual_model ?? turn.model ?? "取得できない"} ／ 努力度 {turn.effort ?? "指定なし"}</dd>
        {found && (
          <>
            <dt>変わったファイル</dt>
            <dd>{found.files.length ? found.files.map((path) => <code key={path}>{path === ".." ? "作業場所の外" : path}</code>) : "なし"}</dd>
            <dt>使った量</dt>
            <dd>
              {found.usage.length === 0 && "取得できない"}
              {found.usage.map((one, n) => (
                <p key={n}>{providerName(one.provider)}{one.model && `（${one.model}）`}　入力 {count(one.input)}、うちキャッシュ {count(one.cached)}、出力 {count(one.output)}</p>
              ))}
            </dd>
          </>
        )}
      </dl>
      {failed && <p className="said" role="status">取得できない：{failed}</p>}
      {!found && !failed && <p className="muted">読んでいます。</p>}
      {parts && (
        <>
          <Lines title="渡したもの" all={parts.given} />
          <Lines title="省いたもの" all={parts.omitted} />
          <Lines title="エージェントが開いたもの" all={parts.opened} />
        </>
      )}
      <label><input type="checkbox" checked={raw} onChange={(e) => onRaw(e.target.checked)} />返事を原文で見る</label>
      <TurnOps thread={talk.id} turn={turn} />
    </div>
  );
}

function Lines({ title, all }: { title: string; all: Line[] }) {
  if (!all.length) return <p className="muted">{title}　なし</p>;
  return (
    <>
      <p className="who">{title}　{all.length}件</p>
      <table>
        <tbody>
          {all.map((line, n) => (
            <tr key={n}>
              <td>{line.section}</td>
              <td>
                {line.what}{line.why && `（${line.why}）`}<PeekButton of={line.open} />
                {line.text && <details><summary>文を見る</summary><pre>{line.text}</pre></details>}
              </td>
              <td className="n">{line.count > 1 ? `${line.count}件` : size(line.bytes)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </>
  );
}
