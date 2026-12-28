// 会話を消す窓（docs/DETAIL.md 11章「会話を消すとき」）。失うものと、消しても残るものを、分けて出す。
import { useState } from "react";

import { Refused, change } from "./api.ts";
import { ACCEPT, type EraseShown, isAccepted, needed, PLACES_STAY, placeLeft, refusedNeeds, sentWords, writtenWords } from "./erasing.ts";
import { forget, useView } from "./live.ts";
import { LETTERS } from "./ops.ts";
import { OpDialog, Part, useLook, useOp } from "./opsParts.tsx";
import { visible } from "./permit.ts";
import type { Talk } from "./types.ts";
import { nameOf, time } from "./words.ts";

export function EraseDialog({ talk, onClose }: { talk: Talk; onClose: () => void }) {
  const { talks } = useView();
  const path = `/api/v1/threads/${talk.id}/erase`;
  const { found, failed, reload } = useLook<EraseShown>(path);
  const { busy, act, said, clear } = useOp();
  /** 承知の印。言葉ごとの、印を付けた中身 */
  const [ticked, setTicked] = useState<Record<string, string | undefined>>({});
  /** 消そうとして、承知が要ると断られたもの */
  const [refused, setRefused] = useState<Record<string, string | null>>({});
  const named = (id: string) => `「${nameOf(talks.find((one) => one.id === id))}」`;
  const needs = found ? needed(found, refused) : [];
  const again = () => (clear(), setTicked({}), setRefused({}), reload());
  const go = () => act(async () => {
    await change("POST", path, { seen: found!.seen, accept: needs.map((one) => one.word) });
    onClose();
    forget(talk.id);
  }, (error) => {
    if (!(error instanceof Refused)) return undefined;
    if (error.code === "conflict") {
      setTicked({});
      setRefused({});
      reload();
      return "見た後に増えたので、読み直しました。もう一度確かめてください。";
    }
    if (!error.needs.length) return undefined;
    setRefused((before) => ({ ...before, ...refusedNeeds(error.needs, error.detail) }));
    reload();
    return error.message;
  });
  const ready = needs.every((one) => isAccepted(one, ticked));
  return (
    <OpDialog title="この会話を消しますか" onClose={onClose}
      // 始めた操作は、窓を閉じても止まらない
      cancel={busy ? "閉じる（消す操作は続く）" : "やめる"}
      said={<>{busy && <p className="muted" role="status">消しています。会話を止め、CLIが終わるのを待つので、25秒ほど返らないことがあります。</p>}{said}</>}
      more={(failed || said || needs.some((one) => one.word !== "unsettled")) && <button disabled={busy} onClick={again}>読み直す</button>}
      ok={found && <button className="danger" disabled={busy || found.answering || !ready} onClick={go}>{found.background ? "裏の処理を失い、" : ""}会話を消す</button>}>
      {!found && !failed && <p className="muted">確かめています。</p>}
      {failed && <p className="said" role="status">確かめられない：{failed}</p>}
      {found && (
        <>
          <p>「{nameOf(talk)}」を消します。<strong>元に戻せません。</strong>番号と日時だけが残ります。</p>
          {found.answering && <p className="bad">応答中は消せません。先に停止してください。</p>}
          {found.background && <p className="bad">{found.background}。</p>}
          <Part title="失うもの" all={[
            "会話の中身（入力、返事、現在地、渡したものの一覧、この会話だけが使う添付）",
            found.inputs > 0 && `まだ送っていない入力 ${found.inputs}件`,
            found.unrecorded > 0 && `記録先のない「決まったこと」${found.unrecorded}件`,
          ]} />
          <Part title="終わりになる依頼と質問" all={found.letters.map((one) => (one.mine
            ? `こちらから${named(one.peer)}への${LETTERS[one.kind] ?? "送ったもの"}：取り下げる`
            : `${named(one.peer)}からの${LETTERS[one.kind] ?? "受けたもの"}：断ったと相手に知らせる`))} />
          <Part title="消しても残るもの" all={[
            ...sentWords(found.sent, named).map((words) => `${words}（相手の会話に残る）`),
            ...found.heirs.map((one) => `${one.kind === "fork" ? "分けて写した会話" : "続きの会話"}「${nameOf(one)}」`),
            found.backups.length > 0 && `控え ${found.backups.length}件（期限まで残る）：${found.backups.map((one) => (one.at ? time(one.at) : "作った時刻は分からない")).join("、")}`,
            ...found.places.map(placeLeft),
          ]} />
          {found.places.length > 0 && <p className="muted">{PLACES_STAY}</p>}
          <Part title="WMHとKBPに書いたもの（消しても残る）" all={writtenWords(found.wrote, true)} />
          {needs.length > 0 && (
            <fieldset className="op-part">
              <legend>消すには、次の承知が要ります</legend>
              {needs.map((one) => (
                <label key={one.word}>
                  <input type="checkbox" disabled={busy} checked={isAccepted(one, ticked)}
                    onChange={(e) => setTicked({ ...ticked, [one.word]: e.target.checked ? one.of : undefined })} />
                  {ACCEPT[one.word]}
                  {one.why && <span className="muted">　わけ：{visible(one.why)}</span>}
                </label>
              ))}
            </fieldset>
          )}
        </>
      )}
    </OpDialog>
  );
}
