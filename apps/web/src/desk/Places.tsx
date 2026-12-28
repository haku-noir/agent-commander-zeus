// 作業場所（登録、worktree、差分、衝突、片付け、初めの登録）、公開の区分、pushの方針、凍結。
import { useState } from "react";

import { change, settle } from "./api.ts";
import { Import } from "./Import.tsx";
import { addedRefs, policyLoosens } from "./importing.ts";
import { reread, useView } from "./live.ts";
import { Confirm } from "./opsParts.tsx";
import { Pick, useAct } from "./parts.tsx";
import { Register } from "./Register.tsx";
import { visible } from "./permit.ts";
import type { Place, Repository, Unreached } from "./types.ts";
import { audienceWords, nameOf, policyWords, time, workStepWords, workWords } from "./words.ts";
import { Conflicts, WorkspaceDiff } from "./WorkspaceDiff.tsx";

export function Places() {
  const { places, repositories, talks } = useView();
  /** 最後に作ったworktreeの、場所と知らせ */
  const [made, setMade] = useState<Made | null>(null);
  const row = (place: Place) => <PlaceRow key={place.id} place={place} onMade={setMade} />;
  return (
    <section className="page">
      <Register />
      <Import />
      {made && (
        <div className="card" role="status">
          <p>worktreeを作りました：{made.path}（ブランチ {made.branch}）</p>
          {made.warnings.map((one) => <p className="warn" key={one.code}>{one.message}</p>)}
        </div>
      )}
      <Conflicts places={places} talks={talks} />
      {places.filter((one) => !one.repository).map((one) => <div className="card" key={one.id}>{row(one)}</div>)}
      {repositories.map((one) => (
        <div className="card" key={one.id} role="group" aria-label="リポジトリ">
          {places.filter((place) => place.repository === one.id).map(row)}
          <p className="muted">リポジトリ {one.id.slice(0, 10)}</p>
          <Audience repository={one} />
          <Policy key={one.push_policy} repository={one} />
          <Freeze repository={one} />
        </div>
      ))}
    </section>
  );
}

interface Made { path: string; branch: string; warnings: { code: string; message: string }[] }

function PlaceRow({ place, onMade }: { place: Place; onMade: (made: Made) => void }) {
  const { talks, listed } = useView();
  const [open, setOpen] = useState(false);
  const [asked, setAsked] = useState<"worktree" | "archive" | null>(null);
  const [name, setName] = useState("");
  const users = talks.filter((one) => one.workspace === place.id && !one.archived_at);
  const make = async () => {
    onMade(await change<Made>("POST", `/api/v1/workspaces/${place.id}/worktrees`, { name: name.trim() }));
    setName("");
    await reread.places();
  };
  return (
    <div role="group" aria-label={`作業場所 ${visible(place.name)}`}>
      <b>{visible(place.name)}</b>{place.kind === "worktree" && <span className="muted">　worktree</span>}
      <p className="muted">{place.path}</p>
      <p>
        <button aria-expanded={open} onClick={() => setOpen(!open)}>{open ? "差分を閉じる" : "差分を見る"}</button>
        {place.repository && !place.frozen && <button onClick={() => setAsked("worktree")}>worktreeを作る…</button>}
        <button onClick={() => setAsked("archive")}>片付ける…</button>
      </p>
      {open && <WorkspaceDiff workspace={place.id} />}
      {asked === "worktree" && (
        <Confirm title="worktreeを作る" ok="作る" onClose={() => setAsked(null)} onOk={make}>
          <p>「{visible(place.name)}」のリポジトリから、worktreeと新しいブランチを作り、作業場所に加えます。</p>
          <input aria-label="worktreeの名前" placeholder="名前（英数字と - _ .）" value={name} onChange={(e) => setName(e.target.value)} />
          <p className="muted">最後のコミットから始まります。保存していない変更は入りません。置く場所は、元のリポジトリの隣の「フォルダの名前-worktrees」です（acz.toml の [worktrees] で替えられます）。</p>
        </Confirm>
      )}
      {asked === "archive" && (
        <Confirm title="作業場所を片付ける" ok="片付ける" onClose={() => setAsked(null)}
          onOk={() => change("POST", `/api/v1/workspaces/${place.id}/archive`, {}).then(reread.places)}>
          <p>「{visible(place.name)}」を、この一覧と、新しい会話の作業場所の選びから外します。</p>
          {!listed && <p className="warn">使っている会話は、取得できていません。</p>}
          {users.length > 0 && <p>使っている会話 {users.length}件：{users.map(nameOf).join("、")}。そのまま続けられますが、分けることはできなくなります。</p>}
          <p>フォルダとブランチは消しません。同じ場所を登録し直すと、戻ります。</p>
        </Confirm>
      )}
    </div>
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

export function Policy({ repository }: { repository: Repository }) {
  const { server } = useView();
  const [to, setTo] = useState(repository.push_policy ?? "confirm");
  const [refs, setRefs] = useState(repository.push_refs?.join(" ") ?? "");
  const [asked, setAsked] = useState<{ was: Repository; to: object } | null>(null);
  const { busy, act, said } = useAct();
  const push_refs = to === "listed" ? refs.split(/\s+/).filter(Boolean) : undefined;
  const added = addedRefs(repository, to, push_refs);
  const loosens = policyLoosens(repository, to, push_refs);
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
