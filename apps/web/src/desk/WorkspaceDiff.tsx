// 作業場所の、今のコミットとの違いと、worktreeの間の編集の衝突。
import { useView } from "./live.ts";
import { useList, useLook } from "./opsParts.tsx";
import { visible } from "./permit.ts";
import { Lines } from "./PushDiff.tsx";
import type { Place, Talk } from "./types.ts";
import { nameOf, shownName } from "./words.ts";

interface File { path: string; code: string; size: number | null; binary: boolean; patch: string | null; cut: boolean }

/** `git status --porcelain` の2文字 */
function codeWords(code: string): string {
  if (code === "??") return "Gitが知らない";
  if (code.includes("U") || code === "AA" || code === "DD") return "衝突している";
  const found = Object.entries({ D: "削除", A: "追加", R: "名前の変更", C: "複製" }).find(([mark]) => code.includes(mark));
  return found?.[1] ?? "変更";
}

/** 行の初めの印は残し、ファイルの見出し（最初の `@@` より前）は出さない */
function patchLines(patch: string) {
  const all = patch.replace(/\n$/, "").split("\n");
  const from = all.findIndex((line) => line.startsWith("@@"));
  return all.slice(Math.max(from, 0)).map((line) => ({ mark: line.slice(0, 1), text: line.slice(1), hidden: false }));
}

export function WorkspaceDiff({ workspace }: { workspace: string }) {
  const { found, failed, reload } = useLook<{ files: File[]; cut: boolean }>(`/api/v1/workspaces/${workspace}/diff`);
  if (failed) return <p className="warn">差分を出せない：{failed}<button onClick={reload}>もう一度読む</button></p>;
  if (!found) return <p className="muted">差分を読んでいる。</p>;
  return (
    <div className="diff">
      <div className="inside">
        <p>
          {found.files.length || found.cut ? `今のコミットと違うファイル　${found.files.length}件` : "今のコミットとの違いはありません。"}
          <button onClick={reload}>読み直す</button>
        </p>
        {found.files.map((file) => (
          <details key={file.path}>
            <summary>
              {visible(file.path)}　{codeWords(file.code)}
              {file.binary && "　中身は比べない（バイナリか、大きい）"}
              {file.size !== null && `　${file.size}バイト`}
            </summary>
            {file.patch ? <Lines of={patchLines(file.patch)} /> : !file.binary && <p className="muted">中身の違いは出さない。</p>}
            {file.cut && <p className="warn">差分は途中まで。</p>}
          </details>
        ))}
        {found.cut && <p className="warn">ファイルが多すぎるので、ほかは出していない。</p>}
      </div>
    </div>
  );
}

export function Conflicts({ places, talks }: { places: Place[]; talks: Talk[] }) {
  const { works } = useView();
  const { found, failed, reload } = useList<{ conflicts: { path: string; threads: string[] }[]; unread: string[] }>("/api/v1/conflicts", works);
  const talk = (id: string) => nameOf(talks.find((one) => one.id === id));
  const unread = found?.unread.map((id) => shownName(places.find((one) => one.id === id)?.name, "名前は取得できない")) ?? [];
  return (
    <div className="card" role="group" aria-label="編集の衝突">
      <p>
        <b>編集の衝突</b>
        <button onClick={() => void reload()}>調べ直す</button>
      </p>
      {failed && <p className="warn">調べられない：{failed}</p>}
      {!found && !failed && <p className="muted">調べている。</p>}
      {found && !failed && found.conflicts.length === 0 && unread.length === 0 && <p className="muted">別々のworktreeで、同じファイルを直している所はありません。</p>}
      {found?.conflicts.map((one) => <p className="bad" key={one.path}>{visible(one.path)}：{one.threads.map(talk).join("、")}</p>)}
      {unread.length > 0 && <p className="warn">{unread.join("、")} は読めないので、そことの衝突は分からない。</p>}
    </div>
  );
}
