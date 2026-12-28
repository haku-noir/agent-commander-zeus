// 開いた対象の中身と、判断の欄。見せたものの版を、そのまま送る。
import { useEffect, useState } from "react";

import { change } from "./api.ts";
import { ACTION_WORDS, type Action, type Decision, EMPTY, type Form, type Look, type Turn, actionsOf, changedSince, inputOf, look, reloaded, written } from "./inbox.ts";
import { reread, useView } from "./live.ts";
import { useAct } from "./parts.tsx";
import { ProxyView, open, said as saidAt } from "./Proxy.tsx";
import { lookProxy, unreadWhy } from "./proxy.ts";
import { Choice, type Item, Loosened, Shown } from "./Shown.tsx";
import { useArmed } from "./steady.tsx";

/** 一つの操作の入力と、送るボタン */
function Act({ action, turn, item, form, set, report, armed, busy, send }: {
  action: Action; turn: Turn; item: Item; form: Form; set: (part: Partial<Form>) => void; report: string | null; armed: boolean; busy: boolean;
  send: (input: Record<string, unknown>) => void;
}) {
  const options = item.detail?.options ?? [];
  const input = inputOf(action, form, turn, report, options.map((one) => one.no));
  const [name, happens] = ACTION_WORDS[action];
  const field = (label: string, key: "text" | "scope" | "condition" | "reason" | "note", rows = 3) => (
    <label>{label}<textarea aria-label={label} rows={rows} value={form[key]} onChange={(e) => set({ [key]: e.target.value })} /></label>
  );
  return (
    <form className="judge" aria-label={name} onSubmit={(e) => (e.preventDefault(), input && send(input))}>
      {action === "question.conclude" && (
        <>
          {options.map((one) => (
            <label key={one.no}><input type="radio" name={`choice ${item.ref}`} checked={form.choice === one.no} onChange={() => set({ choice: one.no })} /><Choice of={one} recommended={item.detail?.recommended} /></label>
          ))}
          {!!options.length && <label><input type="radio" name={`choice ${item.ref}`} checked={form.choice === "text"} onChange={() => set({ choice: "text" })} />選ばずに、文で決める</label>}
          {(!options.length || form.choice === "text") && field("答え", "text")}
          {field("当てはまる範囲（なくてもよい）", "scope", 1)}
          {turn.target_changed && <label><input type="checkbox" checked={form.old} onChange={(e) => set({ old: e.target.checked })} />対象は新しい版になっている。前の版についての答えとして確定する</label>}
        </>
      )}
      {action === "question.answer" && (
        <>
          <label><input type="radio" checked={form.kind === "answer"} onChange={() => set({ kind: "answer" })} />回答する</label>
          <label><input type="radio" checked={form.kind === "counter"} onChange={() => set({ kind: "counter" })} />質問を返す</label>
          {field("本文", "text")}
        </>
      )}
      {action === "question.defer" && <>{field("いつ決めるか（条件）", "condition", 2)}{field("わけ（なくてもよい）", "reason", 2)}</>}
      {action === "task.accept" && turn.old_version && <label><input type="checkbox" checked={form.meets} onChange={(e) => set({ meets: e.target.checked })} />報告は古い版のもの。今の版の条件も満たしている</label>}
      {(action === "task.accept" || action === "goal.achieve" || action === "proposal.accept") && field("ひとこと（なくてもよい）", "note", 1)}
      {(action === "task.return" || action === "proposal.return" || action === "proposal.reject" || action === "review.cancel") && field("わけ", "reason")}
      <p className="muted">{happens}</p>
      {action === "proposal.accept" && <Loosened item={item} />}
      <button className="main" disabled={!armed || busy || !input}>{name}</button>
    </form>
  );
}

/** `now` は、今の一覧の行。なくなっていれば `null`。`held` は、判断させないわけ */
export function Judge({ turn, now, held }: { turn: Turn; now: Turn | null; held: string | null }) {

  /** 欄と送る中身を決める行。読み直すと決めるまで替えない */
  const [row, setRow] = useState(turn);
  const [read, setRead] = useState<Look<Item>>({});
  const [again, setAgain] = useState(0);
  const [picked, setAction] = useState<Action | null>(null);
  const [form, setForm] = useState<Form>(EMPTY);
  /** 読み直した。書いた文は、前に読んだ中身を見て書いたもの */
  const [carried, setCarried] = useState(false);
  const [result, setResult] = useState<Decision | null>(null);
  const armed = useArmed(read.item);
  const { busy, act, said } = useAct();
  useEffect(() => {
    let gone = false;
    // 読み直しは、一覧を読み終えてから始まるので、`now` は今の行
    const latest = now ?? row;
    setRow(latest);
    setRead({});
    (latest.kind === "proxy_review" ? lookProxy(open, saidAt, latest) : look(open, latest)).then((found) => gone || setRead(found), (error: Error) => gone || setRead({ failed: error.message }));
    return () => void (gone = true);
  }, [again]);
  const reload = async () => {
    setResult(null);
    setRead({});
    setForm(reloaded);
    setCarried(true);
    await reread.inbox();
    setAgain((n) => n + 1);
  };
  const { decided } = useView();
  /** 返事が結果待ちでも、後で分かった結果を使う */
  const late = result && (decided.find((one) => one.op === result.op) ?? result);
  // 返事の後で競合と分かったものも、読み直して見せる
  useEffect(() => void (late?.state === "conflict" && reload()), [late?.state]);
  const { item, report } = read;
  // 何を記録したかを読めていない記録は、認めさせない
  const refused = (one: Action) => one === "review.confirm" && !!item?.proxy && unreadWhy(item.proxy.record) !== null;
  const action = picked && actionsOf(row.kind).includes(picked) && !refused(picked) ? picked : null;
  const changed = !!item && !!now && changedSince(item, row, now);
  const send = (input: Record<string, unknown>) => act(async () => {
    const done = await change<Decision>("POST", "/api/v1/decisions", {
      what: action, ref: item!.ref, position: read.position ?? null, input,
      // 代理の記録は、記録の番号が判断を指すので、更新番号を渡さない
      expect: action!.startsWith("review.") ? undefined : item!.rev,
    });
    setResult(done);
    if (done.state === "done") setForm(EMPTY);
    // 変わっていたら、今のものを読み直して見せる
    await Promise.all([done.state === "conflict" ? reload() : reread.inbox(), reread.decisions()]);
  });
  // 結果の文は、行の「前に送った判断」に出る
  const blocked = held !== null || late?.state === "pending" || late?.state === "done";
  return (
    <div className="opened">
      {!item && !read.failed && !read.gone && <p className="muted">読んでいる。</p>}
      {read.failed && <p className="warn">取得できないので、判断できない：{read.failed} <button onClick={reload}>もう一度読む</button></p>}
      {read.gone && <p className="warn">この対象は、もうない。</p>}
      {item && (item.proxy ? <ProxyView turn={row} proxy={item.proxy} /> : <Shown kind={row.kind} item={item} report={report} />)}
      {!now && !held && late?.state !== "done" && <p className="warn">この対象は、あなたの番ではなくなった。</p>}
      {changed && <p className="warn">開いた後に、変わった。読み直すまで、決められない。<button onClick={reload}>読み直す</button></p>}
      {late?.state === "done" && now && <p><button onClick={reload}>今の様子を読む</button></p>}
      {item && now && !changed && !blocked && (
        <>
          <div role="group" aria-label="判断">
            {actionsOf(row.kind).map((one) => <button key={one} aria-pressed={action === one} disabled={!armed || refused(one)} onClick={() => setAction(action === one ? null : one)}>{ACTION_WORDS[one][0]}…</button>)}
          </div>
          {carried && written(form) && <p className="warn">前に読んだ内容を見て書いた文が残っている。送る前に確かめてください。</p>}
          {action && <Act action={action} turn={row} item={item} form={form} set={(part) => setForm({ ...form, ...part })} report={report?.ref ?? null} armed={armed} busy={busy} send={send} />}
        </>
      )}
      {held && <p className="muted">{held}</p>}
      {said}
    </div>
  );
}
