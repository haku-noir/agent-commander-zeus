// 作業場所、公開の区分、pushの方針、凍結。
import { useState } from "react";

import { change, settle } from "./api.ts";
import { useView } from "./live.ts";
import { Pick, useAct } from "./parts.tsx";
import { nameOf } from "./Talk.tsx";
import type { Repository, Unreached } from "./types.ts";
import { audienceWords, policyWords, time, workStepWords, workWords } from "./words.ts";

export function Places() {
  const { places, repositories } = useView();
  const [to, setTo] = useState({ path: "", name: "" });
  const { busy, act, said } = useAct();
  const add = () => act(async () => (await change("POST", "/api/v1/workspaces", { path: to.path.trim(), name: to.name }), setTo({ path: "", name: "" })));
  return (
    <section className="page">
      <form className="card" onSubmit={(e) => (e.preventDefault(), void add())}>
        <input aria-label="フォルダの場所" placeholder="フォルダの、絶対の場所" value={to.path} onChange={(e) => setTo({ ...to, path: e.target.value })} />
        <input aria-label="名前" placeholder="名前（なければフォルダの名前）" value={to.name} onChange={(e) => setTo({ ...to, name: e.target.value })} />
        <button disabled={busy || !to.path.trim()}>作業場所を登録する</button>
        {said}
      </form>
      {places.filter((one) => !one.repository).map((one) => <div className="card" key={one.id}><b>{one.name}</b><p className="note">{one.path}</p></div>)}
      {repositories.map((one) => (
        <div className="card" key={one.id} role="group" aria-label="リポジトリ">
          {places.filter((place) => place.repository === one.id).map((place) => <div key={place.id}><b>{place.name}</b><p className="note">{place.path}</p></div>)}
          <p className="note">リポジトリ {one.id.slice(0, 10)}</p>
          <Audience repository={one} />
          <Policy key={one.push_policy} repository={one} />
          <Freeze repository={one} />
        </div>
      ))}
    </section>
  );
}

export function Audience({ repository }: { repository: Repository }) {
  const [to, setTo] = useState("");
  const { busy, act, said } = useAct();
  const chosen = to || repository.audience || "private";
  return (
    <p>
      公開の区分：{audienceWords(repository.audience)}
      <Pick label="公開の区分" value={chosen} from={["private", "public", "local"]} words={audienceWords} onPick={setTo} />
      <button disabled={busy || chosen === repository.audience} onClick={() => act(() => change("PATCH", `/api/v1/repositories/${repository.id}`, { audience: chosen }))}>区分を決める</button>
      {chosen === "local" && chosen !== repository.audience && "pushも禁止になります。区分を戻しても、禁止は残ります。"}
      {said}
    </p>
  );
}

function Policy({ repository }: { repository: Repository }) {
  const [to, setTo] = useState(repository.push_policy ?? "confirm");
  const [refs, setRefs] = useState(repository.push_refs?.join(" ") ?? "");
  const { busy, act, said } = useAct();
  const push_refs = to === "listed" ? refs.split(/\s+/).filter(Boolean) : undefined;
  return (
    <p>
      pushの方針：{policyWords(repository.push_policy)}
      <Pick label="pushの方針" value={to} from={["confirm", "listed", "deny"]} words={policyWords} onPick={setTo} />
      {to === "listed" && <input aria-label="送ってよいブランチとタグ" placeholder="refs/heads/main refs/tags/v1" value={refs} onChange={(e) => setRefs(e.target.value)} />}
      <button disabled={busy} onClick={() => act(() => change("PATCH", `/api/v1/repositories/${repository.id}`, { push_policy: to, push_refs }))}>方針を決める</button>
      {said}
    </p>
  );
}

function Freeze({ repository }: { repository: Repository }) {
  const { works } = useView();
  const { busy, act, said } = useAct();
  const at = `/api/v1/repositories/${repository.id}`;
  const looked = works.some((one) => one.of === repository.id && one.kind === "look" && one.state !== "running");
  return (
    <div>
      {repository.frozen_at ? (
        <p>
          <strong>凍結中（{time(repository.frozen_at)}から）</strong>
          <button disabled={busy} onClick={() => act(() => change("POST", `${at}/thaw`, {}))}>解除する</button>
          <button disabled={busy} onClick={() => act(() => settle(`${at}/check`))}>OSの設定が付いているかを確かめる</button>
        </p>
      ) : (
        <p>
          <button disabled={busy} onClick={() => act(() => settle(`${at}/look`))}>凍結の前に調べる</button>
          <button disabled={busy || !looked} onClick={() => act(() => change("POST", `${at}/freeze`, {}))}>凍結する</button>
          書き込みとpushを止めます。使っている会話の応答も止まります。
        </p>
      )}
      <Works of={repository.id} />
      {said}
    </div>
  );
}

/** 長くかかる仕事の様子と結果。 */
export function Works({ of }: { of: string }) {
  const { works, talks } = useView();
  const missed = (words: string, all?: Unreached[]) => all?.map((one) => <p className="ask" key={one.path}>{words}：{one.path}（{one.why}）</p>);
  return works.filter((one) => one.of === of).map(({ kind, state, step, why, result }) => (
    <div className="work" key={kind}>
      <p>{workWords(kind)}：{state === "running" ? (step ? workStepWords(step) : "行っている") : state === "failed" ? `できなかった。${why}` : result?.done === false ? "後の操作に替わったので、やめた" : "終わった"}</p>
      {Array.isArray(result?.places) && result.places.map((one) => <p className="note" key={one.path}>{one.path}　保存していない変更：{one.unsaved === null ? "調べられない" : `${one.unsaved}件`}</p>)}
      {missed("見つからない場所", result?.gone)}
      {missed("できなかった場所", result?.unreached)}
      {!!result?.more && <p className="ask">できなかった場所が、ほかに{result.more}件</p>}
      {result?.still_running?.map((id) => <p className="ask" key={id}>まだ終わっていない会話：{nameOf(talks.find((one) => one.id === id))}</p>)}
    </div>
  ));
}
