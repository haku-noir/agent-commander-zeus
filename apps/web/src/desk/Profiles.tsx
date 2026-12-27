// 役割（Profile）。指示、実行の初めの値、権限。権限や鍵を増やす前に、何ができるようになるかを示す。
import { useState } from "react";

import { change } from "./api.ts";
import { reread, useView } from "./live.ts";
import { Confirm, OpDialog, Part, useOp } from "./opsParts.tsx";
import { Pick } from "./parts.tsx";
import type { Profile, Server } from "./types.ts";
import { nameOf, providerName } from "./words.ts";

const ACTS: [string, string][] = [["start", "起動"], ["instruct", "指示"], ["stop", "停止"], ["contact", "連絡"], ["merge", "取り込み"]];
const RANGES: [string, string][] = [
  ["starter", "起動元"], ["started", "起動した相手"], ["same_workspace", "同じ作業場所"], ["derived_worktree", "そこから作った作業場所"], ["same_project", "同じProject"],
];
const words = (text: string) => text.split(/\s+/).filter(Boolean);

/** 作るときは、何もないものからの変更として扱う */
const EMPTY: Profile = {
  id: "", name: "", rev: 0, archived: false, instructions: "", with_kbp: "", permissions: {},
  run: { provider: null, model: null, effort: null, others: [], env: [], web_search: false },
};

export function Profiles({ server }: { server: Server }) {
  const { profiles } = useView();
  /** 窓を開いたときに見ていた中身と世代。保存までにほかで変わっていれば、断られる */
  const [editing, setEditing] = useState<{ was: Profile; generation: string } | null>(null);
  const [archiving, setArchiving] = useState<Profile | null>(null);
  const edit = (was: Profile) => setEditing({ was, generation: server.generation });
  return (
    <>
      <h2>役割</h2>
      {profiles.filter((one) => !one.archived).map((one) => (
        <p key={one.id} role="group" aria-label={one.name}>
          <b>{one.name}</b> <button onClick={() => edit(one)}>直す…</button> <button onClick={() => setArchiving(one)}>片付ける…</button>
        </p>
      ))}
      <button onClick={() => edit(EMPTY)}>役割を足す…</button>
      {editing && <Editor {...editing} server={server} onClose={() => setEditing(null)} />}
      {archiving && <Archive profile={archiving} onClose={() => setArchiving(null)} />}
    </>
  );
}

function Archive({ profile, onClose }: { profile: Profile; onClose: () => void }) {
  const { talks } = useView();
  const using = talks.filter((one) => one.profile === profile.id && !one.archived_at);
  return (
    <Confirm title="役割を片付ける" ok="この役割を片付ける" onClose={onClose} onOk={() => change("POST", `/api/v1/profiles/${profile.id}/archive`, {}).then(reread.profiles)}>
      <p>「{profile.name}」は、新しい会話で選べなくなります。<span className="bad">元に戻す操作は、ありません。</span></p>
      <Part title={`使っている会話 ${using.length}件（そのまま続きます）`} all={using.map(nameOf)} />
    </Confirm>
  );
}

/** 保存すると、できるようになること */
function added(was: Profile, permissions: Profile["permissions"], env: string[], web: boolean) {
  const acts = ACTS.flatMap(([act, label]) => {
    const ranges = RANGES.filter(([range]) => permissions[act]?.includes(range) && !was.permissions[act]?.includes(range));
    return ranges.length ? [`${label}：${ranges.map(([, name]) => name).join("、")}`] : [];
  });
  const keys = env.filter((name) => !was.run.env.includes(name)).map((name) => `環境変数「${name}」の値を読める`);
  return [...acts, ...keys, ...(web && !was.run.web_search ? ["Webを検索できる"] : [])];
}

function Editor({ was, generation, server, onClose }: { was: Profile; generation: string; server: Server; onClose: () => void }) {
  const [name, setName] = useState(was.name);
  const [instructions, setInstructions] = useState(was.instructions);
  const [withKbp, setWithKbp] = useState(was.with_kbp);
  const [provider, setProvider] = useState(was.run.provider ?? "");
  const [model, setModel] = useState(was.run.model ?? "");
  const [effort, setEffort] = useState(was.run.effort ?? "");
  const [env, setEnv] = useState(was.run.env.join(" "));
  const [web, setWeb] = useState(was.run.web_search);
  const [permissions, setPermissions] = useState(was.permissions);
  const [asked, setAsked] = useState<string[] | null>(null);
  const { busy, act, said } = useOp();
  const { talks } = useView();

  const save = () => {
    const body = {
      name, instructions, with_kbp: withKbp, permissions,
      // 実行の初めの値は、まとめて置き換わる。この画面で変えないものは、そのまま返す
      run: { ...was.run, provider: provider || null, model: (provider && model.trim()) || null, effort: (provider && effort.trim()) || null, env: words(env), web_search: web },
    };
    const sent = was.id
      ? change("PATCH", `/api/v1/profiles/${was.id}`, { ...body, rev: was.rev, generation })
      : change("POST", "/api/v1/profiles", body);
    return sent.then(reread.profiles);
  };
  const press = () => {
    const more = added(was, permissions, words(env), web);
    if (more.length) setAsked(more);
    else void act(async () => (await save(), onClose()));
  };
  const allow = (op: string, range: string, on: boolean) => {
    const rest = (permissions[op] ?? []).filter((one) => one !== range);
    const next = { ...permissions, [op]: on ? [...rest, range] : rest };
    if (!next[op].length) delete next[op];
    setPermissions(next);
  };
  const line = (label: string, value: string, set: (value: string) => void, more: object = {}) => (
    <><label>{label}</label><input aria-label={label} value={value} onChange={(e) => set(e.target.value)} {...more} /></>
  );
  const text = (label: string, value: string, set: (value: string) => void) => (
    <><label>{label}</label><textarea aria-label={label} rows={6} value={value} onChange={(e) => set(e.target.value)} /></>
  );
  const using = talks.filter((one) => one.profile === was.id && !one.archived_at);
  return (
    <OpDialog title={was.id ? "役割を直す" : "役割を足す"} onClose={onClose} said={said}
      ok={<button className="main" disabled={busy || !name.trim()} onClick={press}>役割を保存する</button>}>
      <div className="field">
        {line("役割の名前", name, setName)}
        {text("役割の指示", instructions, setInstructions)}
        {(server.connected.kbp || was.with_kbp) && text("KBPにつないだときだけ渡す指示", withKbp, setWithKbp)}
        <label>初めのプロバイダ</label>
        <Pick label="初めのプロバイダ" value={provider} from={["", ...server.providers]} words={(one) => (one ? providerName(one) : "決めない")} onPick={setProvider} />
        {line("初めのモデル", model, setModel, { disabled: !provider, placeholder: provider ? "空なら、プロバイダの初めの値" : "プロバイダと一緒に決める" })}
        {line("初めの努力度", effort, setEffort, { disabled: !provider, placeholder: provider ? "空なら、プロバイダの初めの値" : "プロバイダと一緒に決める" })}
        {line("渡す鍵の名前", env, setEnv, { placeholder: "この役割の会話だけに足す環境変数" })}
        <label>Webの検索</label>
        <label><input type="checkbox" checked={web} onChange={(e) => setWeb(e.target.checked)} />使える（起動のときに決められるプロバイダだけに効く）</label>
      </div>
      {ACTS.map(([op, label]) => (
        <fieldset key={op}>
          <legend>{label}できる相手</legend>
          {RANGES.map(([range, words]) => (
            <label key={range}><input type="checkbox" checked={!!permissions[op]?.includes(range)} onChange={(e) => allow(op, range, e.target.checked)} />{words}</label>
          ))}
        </fieldset>
      ))}
      {was.id && (
        <>
          <p>権限は、保存するとすぐ効きます。指示、モデル、努力度、鍵の名前、Webの検索は、次の応答から効きます。プロバイダは、これから作る会話の初めの値です。</p>
          <Part title={`この役割を使っている会話 ${using.length}件`} all={using.map(nameOf)} />
        </>
      )}
      {asked && (
        <Confirm title="役割にできることを足す" ok="足して保存する" onClose={() => setAsked(null)} onOk={async () => (await save(), onClose())}>
          <p>「{name}」の会話が、次のことをできるようになります。</p>
          <ul>{asked.map((one) => <li className="bad" key={one}>{one}</li>)}</ul>
        </Confirm>
      )}
    </OpDialog>
  );
}
