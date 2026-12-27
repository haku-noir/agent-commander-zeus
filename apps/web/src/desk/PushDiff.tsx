// pushを許す前に見る差分。見つけたもののある行は、サーバーが伏せて返す。
import { useEffect, useState } from "react";

import { ask } from "./api.ts";
import { marked, visible } from "./permit.ts";
import "./diff.css";

export interface Line { mark: string; text: string; hidden: boolean }
interface Message { lines: Line[]; omitted: number }
interface File { name: string; change: string; note: string | null; lines: Line[]; omitted: number }
export interface Diff {
  total: number;
  commits: { id: string; message: Message; files: File[] }[];
  tags: Message[];
  more_files: number;
  partial: boolean;
}

export interface Read { diff: Diff | null; failed: string; again: () => void }

/** 答えを待っている間だけ読む。 */
export function usePushDiff(approval: string, wanted: boolean): Read {
  const [diff, setDiff] = useState<Diff | null>(null);
  const [failed, setFailed] = useState("");
  const [tries, setTries] = useState(0);
  useEffect(() => {
    if (!wanted) return;
    const stop = new AbortController();
    setFailed("");
    ask<Diff>("GET", `/api/v1/approvals/${approval}/push/diff`, undefined, stop.signal).then(
      setDiff,
      (error: Error) => stop.signal.aborted || setFailed(error.message),
    );
    return () => stop.abort();
  }, [approval, wanted, tries]);
  return { diff, failed, again: () => setTries((n) => n + 1) };
}

const CHANGES: Record<string, string> = { added: "追加", changed: "変更", deleted: "削除" };

export const Lines = ({ of }: { of: Line[] }) => (
  <pre className="lines">
    {of.map((line, n) => (
      <span key={n} data-mark={line.mark} className={line.hidden ? "veiled" : undefined}>{`${line.mark}${marked(line.text)}\n`}</span>
    ))}
  </pre>
);

const Omitted = ({ count }: { count: number }) => (count > 0 ? <p className="warn">ここから後ろの{count}行は出していない。</p> : null);

const Text = ({ of }: { of: Message }) => <><Lines of={of.lines} /><Omitted count={of.omitted} /></>;

export function PushDiff({ diff, failed, again }: Read) {
  if (failed) return <p className="warn">差分を出せない：{failed}<button onClick={again}>もう一度読む</button></p>;
  if (!diff) return <p className="muted">差分を読んでいる。</p>;
  const unlisted = diff.total - diff.commits.length;
  return (
    <details className="diff">
      <summary>送るコミットと差分　{diff.total}件</summary>
      <div className="inside">
        {diff.partial && <p className="warn">送り先に尋ねられなかったので、送り先にもうあるコミットも混じっていることがある。</p>}
        {diff.tags.map((tag, n) => <div key={n}><p><b>タグの文</b></p><Text of={tag} /></div>)}
        {diff.commits.map((commit) => (
          <section key={commit.id}>
            <p><b>コミット {commit.id}</b></p>
            <Text of={commit.message} />
            {commit.files.map((file, n) => (
              <details key={n}>
                <summary>
                  {visible(file.name)}　{CHANGES[file.change] ?? file.change}
                  {file.lines.some((line) => line.hidden) && "　伏せた行あり"}
                  {file.note && `　${file.note}`}
                </summary>
                {file.lines.length > 0 ? <Lines of={file.lines} /> : !file.note && <p className="muted">行の違いはない。</p>}
                <Omitted count={file.omitted} />
              </details>
            ))}
          </section>
        ))}
        {unlisted > 0 && <p className="warn">ほかの{unlisted}件のコミットは出していない。</p>}
        {diff.more_files > 0 && <p className="warn">ほかの{diff.more_files}個のファイルは出していない。</p>}
      </div>
    </details>
  );
}
