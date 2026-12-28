// 「初めの登録」（docs/DETAIL.md 10章）。一覧のファイルを読み、行ごとに調べて見せ、確かめてから、1件ずつ保存する。
import { useState } from "react";

import { ask, change } from "./api.ts";
import { type Judged, type Known, type Looked, type Row, type Setting, UNSET, differs, judge, readList, settings } from "./importing.ts";
import { reread, useView } from "./live.ts";
import { Confirm } from "./opsParts.tsx";
import { visible } from "./permit.ts";
import type { Done, Place } from "./types.ts";
import { audienceWords, policyWords } from "./words.ts";

const MOST_BYTES = 1024 * 1024;

interface Result { done: Judged[]; failed?: { one: Judged; why: string; registered: boolean }; rest: Judged[] }

const sent = (one: Judged) => one.row.audience !== undefined || one.row.push_policy !== undefined;
const same = (a: Setting, b: Setting) =>
  settings({ line: 0, path: "", ...pick(a) }) === settings({ line: 0, path: "", ...pick(b) });
const pick = (of: Setting) => ({ audience: of.audience ?? undefined, push_policy: of.push_policy ?? undefined, push_refs: of.push_refs ?? undefined });
const label = (one: Judged) => `${one.row.line}件目　${visible(one.row.name ?? one.found?.name ?? one.row.path)}`;

/** 1件ずつ登録して、設定を合わせる。断られたら、そこで止める */
async function apply(rows: Judged[], generation: string): Promise<Result> {
  /** この回に変えたリポジトリの、今の設定 */
  const changed = new Map<string, Setting>();
  for (const [at, one] of rows.entries()) {
    let registered = false;
    try {
      const found = one.found!;
      const { items } = await change<Done>("POST", "/api/v1/workspaces", { path: found.path, name: one.row.name });
      registered = true;
      if (!sent(one)) continue;
      const workspace = items[0].ref.split("/").pop();
      const read = async () => (await ask<{ repositories: Known[] }>("GET", "/api/v1/repositories")).repositories;
      const { workspaces } = await ask<{ workspaces: Place[] }>("GET", "/api/v1/workspaces");
      const id = workspaces.find((place) => place.id === workspace)?.repository;
      const now = (await read()).find((repository) => repository.id === id);
      if (!id || !now) throw new Error("登録した作業場所のリポジトリを取得できない");
      // 見せた値と違えば、知らずに緩めないように、やめる
      const shown = changed.get(id) ?? found.repositories.find((repository) => repository.id === id) ?? UNSET;
      if (!same(now, shown)) throw new Error("調べた後で、このリポジトリの設定が変わった。ファイルを読み直して、確かめてください");
      if (!differs(now, one.row)) continue;
      const { audience, push_policy, push_refs } = one.row;
      const seen = { audience: now.audience, push_policy: now.push_policy, push_refs: now.push_refs };
      await change("PATCH", `/api/v1/repositories/${id}`, { audience, push_policy, push_refs, generation, seen });
      changed.set(id, (await read()).find((repository) => repository.id === id) ?? UNSET);
    } catch (error) {
      return { done: rows.slice(0, at), failed: { one, why: (error as Error).message, registered }, rest: rows.slice(at + 1) };
    }
  }
  return { done: rows, rest: [] };
}

async function look(row: Row): Promise<Looked | string> {
  try {
    return await ask<Looked>("GET", `/api/v1/workspaces/look?path=${encodeURIComponent(row.path)}`);
  } catch (error) {
    return (error as Error).message;
  }
}

function Shown({ one }: { one: Judged }) {
  const { row, found } = one;
  const now = found?.repositories[0];
  return (
    <div role="group" aria-label={`${row.line}件目`} className="import-row">
      <b>{label(one)}</b>
      <p className="muted">{row.path}</p>
      {row.audience !== undefined && <p>公開の区分：{audienceWords(row.audience)}{now && `（今は ${audienceWords(now.audience)}）`}</p>}
      {row.push_policy !== undefined && <p>pushの方針：{policyWords(row.push_policy)} {row.push_refs?.join(" ")}{now && `（今は ${policyWords(now.push_policy)}）`}</p>}
      {found?.workspace && <p className="muted">作業場所は登録済み。</p>}
      {found?.git && !found.repositories.length && <p className="muted">新しいリポジトリ。</p>}
      {found?.repositories.some((repository) => repository.frozen_at) && <p className="warn">凍結中のリポジトリ。</p>}
      {one.loosens.map((why) => <p className="bad" key={why}>緩める：{why}</p>)}
      {!!found?.repositories.length && sent(one) && !one.loosens.length && !one.error && <p className="muted">緩めない。</p>}
      {one.error && <p className="warn">登録しない：{one.error}</p>}
    </div>
  );
}

export function Import() {
  const { server } = useView();
  const [failed, setFailed] = useState("");
  const [judged, setJudged] = useState<Judged[] | null>(null);
  const [looking, setLooking] = useState("");
  /** 開いた確かめの窓が、見せている行 */
  const [asked, setAsked] = useState<Judged[] | null>(null);
  const [result, setResult] = useState<Result | null>(null);
  const load = async (file: File) => {
    setFailed("");
    setJudged(null);
    setResult(null);
    const rows = file.size > MOST_BYTES ? "ファイルが大きすぎる" : readList(await file.text());
    if (typeof rows === "string") return setFailed(rows);
    const found: (Looked | string)[] = [];
    for (const [at, row] of rows.entries()) {
      setLooking(`調べている　${at + 1}/${rows.length}`);
      found.push(await look(row));
    }
    setLooking("");
    setJudged(judge(rows, found));
  };
  const savable = (of: Judged[]) => of.filter((one) => !one.error);
  const good = savable(asked ?? judged ?? []);
  const loose = good.filter((one) => one.loosens.length);
  const opened = good.filter((one) => one.row.audience === "private" && !one.found!.repositories.length);
  const save = async () => {
    setResult(await apply(good, server!.generation));
    setJudged(null);
    await Promise.all([reread.places(), reread.repositories()]);
  };
  return (
    <details className="card">
      <summary>一覧のファイルから、まとめて登録する</summary>
      <p className="muted">ファイルの形は {"{ \"repositories\": [ { \"path\", \"name\", \"audience\", \"push_policy\", \"push_refs\" } ] }"}。path のほかは省けます。</p>
      <input type="file" aria-label="一覧のファイル" accept=".json,application/json" disabled={!!looking}
        onChange={(e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          if (file) void load(file);
        }} />
      {failed && <p className="warn" role="status">読み込まない：{failed}</p>}
      {looking && <p className="muted" role="status">{looking}</p>}
      {judged?.map((one) => <Shown key={one.row.line} one={one} />)}
      {judged && <button className="main" disabled={!good.length || !server} onClick={() => setAsked(judged)}>確かめて登録する（{good.length}件）</button>}
      {result && (
        <div role="status">
          <p>{result.failed ? "途中で止まりました。" : "登録しました。"}済んだもの {result.done.length}件{result.done.length > 0 && `：${result.done.map(label).join("、")}`}</p>
          {result.failed && (
            <>
              <p className="bad">{label(result.failed.one)}：{result.failed.why}{result.failed.registered && "（作業場所は登録した。設定は、変わっていないことがある）"}</p>
              {result.rest.length > 0 && <p>残ったもの {result.rest.length}件：{result.rest.map(label).join("、")}</p>}
            </>
          )}
        </div>
      )}
      {asked && (
        <Confirm title="まとめて登録する" ok="登録する" onClose={() => setAsked(null)} onOk={save}>
          <p>作業場所 {good.length}件を登録し、区分か方針を {good.filter((one) => one.changes).length}件変えます。</p>
          {loose.length > 0 && <p className="bad">登録してあるリポジトリを緩めるもの {loose.length}件：{loose.map(label).join("、")}</p>}
          {opened.length > 0 && <p className="bad">新しいリポジトリを非公開にするもの {opened.length}件：{opened.map(label).join("、")}。pushをまとめて許せて、検査で見つかったものに印を付けずに許せるようになります。</p>}
          {asked.length > good.length && <p className="warn">登録しないもの {asked.length - good.length}件。</p>}
        </Confirm>
      )}
    </details>
  );
}
