// 会話を作る窓と、担当を選び直す窓。担当は、WMHにつないでいるときだけ出す。
import { useEffect, useState } from "react";

import { ask, change } from "./api.ts";
import { open, useView } from "./live.ts";
import { Dialog, Pick, useAct } from "./parts.tsx";
import { visible } from "./permit.ts";
import type { Actor, Done, Talk } from "./types.ts";
import { actorWords, providerName } from "./words.ts";

export interface Seat { actor: string; name: string }

/** 窓で選んだ担当を、頼む形にする。 */
export const seated = ({ actor, name }: Seat) => ({ actor, ...(actor === "new" && name.trim() ? { actor_name: name } : {}) });

export function ActorFields({ profile, seat, onSeat, without }: { profile: string | undefined; seat: Seat; onSeat: (seat: Seat) => void; without: boolean }) {
  const [found, setFound] = useState<{ actors: Actor[]; name: string | null }>({ actors: [], name: null });
  const [failed, setFailed] = useState("");
  useEffect(() => {
    ask<typeof found>("GET", `/api/v1/actors${profile ? `?profile=${profile}` : ""}`).then(setFound, (error: Error) => setFailed(error.message));
  }, [profile]);
  const words = (one: string) =>
    one === "new" ? "新しい担当" : one === "none" ? "担当なし" : actorWords(found.actors.find((actor) => actor.ref === one) ?? { ref: one, name: null });
  return (
    <>
      <label>担当</label>
      <Pick label="担当" value={seat.actor} from={["new", ...(without ? ["none"] : []), ...found.actors.map((one) => one.ref)]} words={words} onPick={(actor) => onSeat({ ...seat, actor })} />
      {seat.actor === "new" && <><label>担当の名前</label><input aria-label="担当の名前" placeholder={visible(found.name ?? "")} value={seat.name} onChange={(e) => onSeat({ ...seat, name: e.target.value })} /></>}
      {failed && <p className="said" role="status">担当の一覧を取得できない：{failed}</p>}
    </>
  );
}

export function NewTalk() {
  const [shown, show] = useState(false);
  return (
    <>
      <button onClick={() => show(true)}>新しい会話</button>
      {shown && <NewDialog onClose={() => show(false)} />}
    </>
  );
}

function NewDialog({ onClose }: { onClose: () => void }) {
  const { places, profiles, server } = useView();
  const [to, setTo] = useState({ workspace: "", profile: "", provider: "", title: "", model: "", effort: "" });
  const [seat, setSeat] = useState<Seat>({ actor: "new", name: "" });
  const { busy, act, said } = useAct();
  const roles = profiles.filter((one) => !one.archived);
  const role = roles.find((one) => one.id === to.profile) ?? roles[0];
  const workspace = to.workspace || places[0]?.id;
  const usual = role?.run.provider || server?.providers[0] || "";
  const provider = to.provider || usual;
  const make = () => act(async () => {
    const written = Object.entries({ title: to.title, model: to.model, effort: to.effort }).filter(([, value]) => value.trim());
    const actor = server?.connected.wmh ? seated(seat) : {};
    const done = await change<Done>("POST", "/api/v1/threads", { workspace, profile: role?.id, provider, ...Object.fromEntries(written), ...actor });
    onClose();
    await open(done.items[0].ref.split("/").at(-1)!);
  });
  const text = (name: "title" | "model" | "effort", label: string, hint: string) => (
    <><label>{label}</label><input aria-label={label} placeholder={hint} value={to[name]} onChange={(e) => setTo({ ...to, [name]: e.target.value })} /></>
  );
  return (
    <Dialog title="新しい会話" onClose={onClose}>
      <form onSubmit={(e) => (e.preventDefault(), void make())}>
        {!workspace ? <p>先に「作業場所」で、フォルダを登録してください。</p> : (
          <div className="field">
            <label>作業場所</label>
            <Pick label="作業場所" value={workspace} from={places.map((one) => one.id)} words={(id) => visible(places.find((one) => one.id === id)!.name)} onPick={(value) => setTo({ ...to, workspace: value })} />
            <label>役割</label>
            <Pick label="役割" value={role?.id ?? ""} from={roles.map((one) => one.id)} words={(id) => visible(roles.find((one) => one.id === id)!.name)} onPick={(value) => setTo({ ...to, profile: value, provider: "" })} />
            <label>プロバイダ</label>
            <Pick label="プロバイダ" value={provider} from={server?.providers ?? []} words={(name) => `${providerName(name)}${name === role?.run.provider ? "（役割の初めの値）" : ""}`} onPick={(value) => setTo({ ...to, provider: value })} />
            {text("title", "題", "書かなくてもよい")}
            {text("model", "モデル", "空なら、役割の値")}
            {text("effort", "努力度", "空なら、役割の値")}
            {server?.connected.wmh && <ActorFields profile={role?.id} seat={seat} onSeat={setSeat} without />}
          </div>
        )}
        {said}
        <div className="foot">
          <button type="button" onClick={onClose}>やめる</button>
          <button className="main" disabled={busy || !workspace}>作る</button>
        </div>
      </form>
    </Dialog>
  );
}

export function ActorDialog({ talk, onClose }: { talk: Talk; onClose: () => void }) {
  const [seat, setSeat] = useState<Seat>({ actor: "new", name: "" });
  const { busy, act, said } = useAct();
  const choose = () => act(async () => {
    await change("POST", `/api/v1/threads/${talk.id}/actor`, seated(seat));
    onClose();
  });
  return (
    <Dialog title="担当を選び直す" onClose={onClose}>
      <div className="field"><ActorFields profile={talk.profile} seat={seat} onSeat={setSeat} without={false} /></div>
      {said}
      <div className="foot">
        <button data-first onClick={onClose}>やめる</button>
        <button className="main" disabled={busy} onClick={choose}>この担当にする</button>
      </div>
    </Dialog>
  );
}
