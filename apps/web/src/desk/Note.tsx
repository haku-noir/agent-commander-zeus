// 現在地。欄ごとに、足す、直す、外す。前の版は、読むだけで開ける。
import { useEffect, useState } from "react";

import { ask, change } from "./api.ts";
import { useView } from "./live.ts";
import { outsideRef } from "./given.ts";
import { Mark, useAct } from "./parts.tsx";
import { PeekButton } from "./Peek.tsx";
import type { Note, NoteLine, Talk } from "./types.ts";
import { NOTE_KINDS, kb, time } from "./words.ts";

/** 書いている項目。`was` は、直し始めたときの項目。足すときはない。 */
interface Draft { kind: string; was: NoteLine | null; text: string; about: string }

const author = (who: string | null) => (who === "user" ? "あなた" : "エージェント");

export function NotePanel({ talk }: { talk: Talk }) {
  const { beat } = useView();
  const at = `/api/v1/threads/${talk.id}/note`;
  const [version, setVersion] = useState<number | null>(null);
  const [note, setNote] = useState<Note | null>(null);
  const [failed, setFailed] = useState("");
  const [again, setAgain] = useState(0);
  const [draft, setDraft] = useState<Draft | null>(null);
  const { busy, act, said } = useAct();
  useEffect(() => {
    let gone = false;
    ask<Note>("GET", version === null ? at : `${at}?version=${version}`).then(
      (read) => gone || (setNote(read), setFailed("")),
      (error: Error) => gone || setFailed(error.message),
    );
    return () => void (gone = true);
  }, [at, version, beat, again]);
  if (!note) return <><h2>現在地</h2><p className="muted">{failed ? `取得できない：${failed}` : "読んでいます。"}</p></>;
  const old = version !== null;
  // 断られたら、今の内容を読み直してから、わけを出す
  const send = (method: string, path: string, body: object) => act(async () => {
    try {
      await change(method, `${at}/items${path}`, { seen: note.seen, ...body });
      setDraft(null);
    } finally {
      setAgain((before) => before + 1);
    }
  });
  const save = (about: string | null) => {
    const { kind, was, text } = draft!;
    const added = about === null ? {} : { about: draft!.about.trim() || null };
    return was ? send("PATCH", `/${was.id}`, { text, ...added }) : send("POST", "", { kind, text, ...added });
  };
  const form = (about: string | null, label: string) => {
    const now = draft!.was && note.items[draft!.kind]?.find((one) => one.id === draft!.was!.id);
    const moved = !!now && (now.text !== draft!.was!.text || now.about !== draft!.was!.about);
    return (
      <div className="draft">
        <textarea autoFocus aria-label={`${label}の文`} rows={2} value={draft!.text} onChange={(e) => setDraft({ ...draft!, text: e.target.value })} />
        {about && <input aria-label={about} placeholder={about} value={draft!.about} onChange={(e) => setDraft({ ...draft!, about: e.target.value })} />}
        {moved && <p className="said" role="status">書いている間に変わった。今は「{now.text}」{now.about && `（${now.about}）`}</p>}
        {draft!.was && !now && <p className="said" role="status">この項目は、書いている間に外された。</p>}
        <button disabled={busy || !draft!.text.trim() || (!!draft!.was && !now)} onClick={() => save(about)}>{moved ? "今の内容を置き換えて保存" : "保存"}</button>
        <button onClick={() => setDraft(null)}>やめる</button>
      </div>
    );
  };
  return (
    <section aria-label="現在地">
      <h2>
        現在地
        <span className="small muted">{note.version ? `第${note.version}版 ・ ${author(note.author)}が直した ${time(note.at!)}` : "まだ書いていない"}</span>
      </h2>
      <p className="muted">
        {kb(note.bytes)} / {kb(note.limit)} KB
        {note.unrecorded > 0 && <span className="stop"> ・ <Mark tone="stop" />未記録の決定 {note.unrecorded}件</span>}
      </p>
      {note.versions.length > 1 && (
        <select aria-label="現在地の版" value={version ?? ""} onChange={(e) => (setDraft(null), setNote(null), setVersion(e.target.value ? Number(e.target.value) : null))}>
          <option value="">今の版</option>
          {note.versions.map((one) => <option key={one.version} value={one.version}>第{one.version}版（{author(one.author)} {time(one.at)}）</option>)}
        </select>
      )}
      {failed && <p className="said" role="status">取得できない：{failed}</p>}
      {NOTE_KINDS.map(({ kind, label, about }) => {
        const lines = note.items[kind] ?? [];
        const adding = draft?.kind === kind && !draft.was;
        return (
          <div key={kind}>
            <h3>
              {label}
              {!old && !(kind === "goal" && lines.length) && <button className="link" aria-label={`${label}を足す`} onClick={() => setDraft({ kind, was: null, text: "", about: "" })}>足す</button>}
            </h3>
            <ul>
              {lines.map((line) => (
                <li key={line.id}>
                  {draft?.was?.id === line.id ? form(about, label) : (
                    <>
                      {line.text}{kind === "see" && <PeekButton of={outsideRef(line.text)} />}
                      <div className="x">
                        <span>{about && (line.about ? <>{about}：{line.about}<PeekButton of={outsideRef(line.about)} /></> : kind === "decided" && <span className="stop">未記録</span>)}</span>
                        {!old && (
                          <span>
                            <button className="link" aria-label={`「${line.text}」を直す`} onClick={() => setDraft({ kind, was: line, text: line.text, about: line.about ?? "" })}>直す</button>
                            <button className="link" aria-label={`「${line.text}」を外す`} disabled={busy} onClick={() => send("POST", `/${line.id}/done`, {})}>外す</button>
                          </span>
                        )}
                      </div>
                    </>
                  )}
                </li>
              ))}
              {draft?.was && draft.kind === kind && !lines.some((line) => line.id === draft.was!.id) && <li>{form(about, label)}</li>}
              {adding && <li>{form(about, label)}</li>}
            </ul>
          </div>
        );
      })}
      {said}
    </section>
  );
}
