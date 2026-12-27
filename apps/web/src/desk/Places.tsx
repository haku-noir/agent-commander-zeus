// 作業場所、公開の区分、pushの方針、凍結。
import { useState } from "react";

import { change, settle } from "./api.ts";
import { reread, useView } from "./live.ts";
import { Confirm } from "./opsParts.tsx";
import { Pick, useAct } from "./parts.tsx";
import type { Repository, Unreached } from "./types.ts";
import { audienceWords, nameOf, policyWords, time, workStepWords, workWords } from "./words.ts";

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
      {places.filter((one) => !one.repository).map((one) => <div className="card" key={one.id}><b>{one.name}</b><p className="muted">{one.path}</p></div>)}
      {repositories.map((one) => (
        <div className="card" key={one.id} role="group" aria-label="リポジトリ">
          {places.filter((place) => place.repository === one.id).map((place) => <div key={place.id}><b>{place.name}</b><p className="muted">{place.path}</p></div>)}
          <p className="muted">リポジトリ {one.id.slice(0, 10)}</p>
          <Audience repository={one} />
          <Policy key={one.push_policy} repository={one} />
          <Freeze repository={one} />
        </div>
      ))}
    </section>
  );
}

/** 区分と方針を変える。見ていた値と世代を付けるので、ほかで変わっていれば、知らずに緩めない */
const decide = (generation: string, was: Repository, to: object) => change("PATCH", `/api/v1/repositories/${was.id}`, {
  ...to, generation, seen: { audience: was.audience, push_policy: was.push_policy, push_refs: was.push_refs },
}).then(reread.repositories);

export function Audience({ repository }: { repository: Repository }) {
  const { server } = useView();
  const [to, setTo] = useState("");
  /** 開いた確かめの窓が、見ていた値 */
  const [asked, setAsked] = useState<{ was: Repository; to: string } | null>(null);
  const { busy, act, said } = useAct();
  const chosen = to || repository.audience || "private";
  // 非公開にすると、まとめての許しを選べて、検査で見つかったものに印を付けずに許せる
  const press = () => chosen === "private"
    ? setAsked({ was: repository, to: chosen })
    : void act(() => decide(server!.generation, repository, { audience: chosen }));
  return (
    <p>
      公開の区分：{audienceWords(repository.audience)}
      <Pick label="公開の区分" value={chosen} from={["private", "public", "local"]} words={audienceWords} onPick={setTo} />
      <button disabled={busy || !server || chosen === repository.audience} onClick={press}>区分を決める</button>
      {chosen === "local" && chosen !== repository.audience && "pushも禁止になります。区分を戻しても、禁止は残ります。"}
      {said}
      {asked && (
        <Confirm title="公開の区分を非公開にする" ok="この区分にする" onClose={() => setAsked(null)}
          onOk={() => decide(server!.generation, asked.was, { audience: asked.to })}>
          <p>「{audienceWords(asked.was.audience)}」から「{audienceWords(asked.to)}」にします。</p>
          <p className="bad">pushをまとめて許せるようになり、検査で見つかったものに、確かめた印を付けずに許せるようになります。</p>
        </Confirm>
      )}
    </p>
  );
}

/** 大きいほど厳しい。決めていなければ、確認すれば可と同じ */
const STRICT: Record<string, number> = { confirm: 1, listed: 2, deny: 3 };

function Policy({ repository }: { repository: Repository }) {
  const { server } = useView();
  const [to, setTo] = useState(repository.push_policy ?? "confirm");
  const [refs, setRefs] = useState(repository.push_refs?.join(" ") ?? "");
  const [asked, setAsked] = useState<{ was: Repository; to: object } | null>(null);
  const { busy, act, said } = useAct();
  const push_refs = to === "listed" ? refs.split(/\s+/).filter(Boolean) : undefined;
  const now = repository.push_policy ?? "confirm";
  const added = now === "listed" ? (push_refs ?? []).filter((one) => !repository.push_refs?.includes(one)) : [];
  const loosens = STRICT[to] < STRICT[now] || added.length > 0;
  const press = () => loosens
    ? setAsked({ was: repository, to: { push_policy: to, push_refs } })
    : void act(() => decide(server!.generation, repository, { push_policy: to, push_refs }));
  return (
    <p>
      pushの方針：{policyWords(repository.push_policy)}
      <Pick label="pushの方針" value={to} from={["confirm", "listed", "deny"]} words={policyWords} onPick={setTo} />
      {to === "listed" && <input aria-label="送ってよいブランチとタグ" placeholder="refs/heads/main refs/tags/v1" value={refs} onChange={(e) => setRefs(e.target.value)} />}
      <button disabled={busy || !server} onClick={press}>方針を決める</button>
      {said}
      {asked && (
        <Confirm title="pushの方針を緩める" ok="この方針にする" onClose={() => setAsked(null)}
          onOk={() => decide(server!.generation, asked.was, asked.to)}>
          <p>「{policyWords(asked.was.push_policy)}」から「{policyWords(to)}」にします。</p>
          <p className="bad">{added.length > 0 ? `${added.join("、")} へも、確認すればpushできるようになります。` : "今は送れないpushが、確認すれば送れるようになります。"}</p>
        </Confirm>
      )}
    </p>
  );
}

function Freeze({ repository }: { repository: Repository }) {
  const { works } = useView();
  const [asked, setAsked] = useState(false);
  const { busy, act, said } = useAct();
  const at = `/api/v1/repositories/${repository.id}`;
  const looked = works.some((one) => one.of === repository.id && one.kind === "look" && one.state !== "running");
  return (
    <div>
      {repository.frozen_at ? (
        <p>
          <strong>凍結中（{time(repository.frozen_at)}から）</strong>
          <button disabled={busy} onClick={() => setAsked(true)}>解除する</button>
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
      {asked && (
        <Confirm title="凍結を解除する" ok="凍結を解除する" onClose={() => setAsked(false)} onOk={() => change("POST", `${at}/thaw`, {})}>
          <p>{time(repository.frozen_at!)}から凍結しています。</p>
          <p className="bad">このリポジトリへの書き込みとpushができるようになり、止まっていた会話が続きます。</p>
        </Confirm>
      )}
    </div>
  );
}

/** 長くかかる仕事の様子と結果。 */
export function Works({ of }: { of: string }) {
  const { works, talks } = useView();
  const missed = (words: string, all?: Unreached[]) => all?.map((one) => <p className="warn" key={one.path}>{words}：{one.path}（{one.why}）</p>);
  return works.filter((one) => one.of === of).map(({ kind, state, step, why, result }) => (
    <div className="work" key={kind}>
      <p>{workWords(kind)}：{state === "running" ? (step ? workStepWords(step) : "行っている") : state === "failed" ? `できなかった。${why}` : result?.done === false ? "後の操作に替わったので、やめた" : "終わった"}</p>
      {Array.isArray(result?.places) && result.places.map((one) => <p className="muted" key={one.path}>{one.path}　保存していない変更：{one.unsaved === null ? "調べられない" : `${one.unsaved}件`}</p>)}
      {missed("見つからない場所", result?.gone)}
      {missed("できなかった場所", result?.unreached)}
      {!!result?.more && <p className="warn">できなかった場所が、ほかに{result.more}件</p>}
      {result?.still_running?.map((id) => <p className="warn" key={id}>まだ終わっていない会話：{nameOf(talks.find((one) => one.id === id))}</p>)}
    </div>
  ));
}
