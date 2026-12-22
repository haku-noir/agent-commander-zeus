import { useState } from "react";

import {
  ApiError,
  type ApprovalItem,
  type ApprovalMode,
  type Question,
  type QuestionOption,
  respondApproval,
  setApprovalMode,
} from "./api";
import { MarkdownBody, ModeToggle } from "./MarkdownView";

const optionLabel = (option: QuestionOption) => (typeof option === "string" ? option : option.label);
const optionDescription = (option: QuestionOption) =>
  typeof option === "string" ? undefined : option.description;

/** 推奨の選択肢を先頭に並べる。 */
function orderedOptions(question: Question): QuestionOption[] {
  const options = question.options ?? [];
  const recommended = options.filter((o) => optionLabel(o) === question.recommended);
  return [...recommended, ...options.filter((o) => optionLabel(o) !== question.recommended)];
}

/** 採用する内容の説明を、読める文章にする。 */
function adoptionText(adoption: unknown): string {
  if (typeof adoption === "string") return adoption;
  if (adoption && typeof adoption === "object") {
    const record = adoption as Record<string, unknown>;
    const summary = record.summary ?? record.title;
    if (typeof summary === "string") return summary;
  }
  return JSON.stringify(adoption, null, 2);
}

function failureText(error: unknown): string {
  if (error instanceof ApiError) {
    if (error.code === "version_mismatch") {
      return "内容が更新されていました。新しい内容を確かめてから回答してください。";
    }
    if (error.code === "already_resolved") {
      return "ほかの回答で、すでに確定しています。";
    }
    return `回答できませんでした（${error.code}）`;
  }
  return "サーバーに接続できません。";
}

interface CardProps {
  item: ApprovalItem;
  /** 項目が属するスレッドの題。会話の中に出すときは省く。 */
  threadTitle?: string;
  /** 回答が通ったとき、または内容が古かったときに、一覧を読み直す。 */
  onSettled: () => void;
}

function useSubmit(item: ApprovalItem, onSettled: () => void) {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const submit = async (resolution: unknown) => {
    setBusy(true);
    setFailure(null);
    try {
      await respondApproval(item.item_id, item.version, resolution);
      onSettled();
    } catch (error) {
      setFailure(failureText(error));
      // 古い版への回答や、確定済みの項目への回答だったときは、新しい状態を読み直す。
      if (error instanceof ApiError && error.status === 409) onSettled();
    } finally {
      setBusy(false);
    }
  };
  return { busy, failure, submit };
}

function ToolPermission({ item, onSettled }: CardProps) {
  const { busy, failure, submit } = useSubmit(item, onSettled);
  const [reason, setReason] = useState("");
  const request = item.payload_json.request;
  return (
    <div className="approval-body">
      {request?.type === "shell" && (
        <>
          <span className="field-label">実行しようとしているコマンド</span>
          <pre className="command">{request.command}</pre>
        </>
      )}
      {request?.type === "file" && (
        <>
          <span className="field-label">
            {request.op === "read" ? "読み取り" : request.op === "delete" ? "削除" : "書き込み"}
            の対象
          </span>
          <pre className="command">{request.path}</pre>
        </>
      )}
      {(item.payload_json.reasons ?? []).length > 0 && (
        <>
          <span className="field-label">確認が要る理由</span>
          <ul className="plain">
            {(item.payload_json.reasons ?? []).map((entry, index) => (
              <li key={index}>{entry.detail}</li>
            ))}
          </ul>
        </>
      )}
      <label className="field">
        <span className="field-label">拒否するときの理由（任意）</span>
        <input type="text" value={reason} onChange={(event) => setReason(event.target.value)} />
      </label>
      {failure && (
        <p className="problem" role="alert">
          {failure}
        </p>
      )}
      <div className="actions">
        <button
          type="button"
          className="button button-primary"
          disabled={busy}
          onClick={() => void submit({ decision: "allow" })}
        >
          許可
        </button>
        <button
          type="button"
          className="button"
          disabled={busy}
          onClick={() =>
            void submit({ decision: "deny", ...(reason.trim() ? { reason: reason.trim() } : {}) })
          }
        >
          拒否
        </button>
      </div>
    </div>
  );
}

interface Answer {
  choice: string | null;
  note: string;
}

function QuestionForm({ item, onSettled }: CardProps) {
  const { busy, failure, submit } = useSubmit(item, onSettled);
  const questions = item.payload_json.questions ?? [];
  const adoption = item.payload_json.adoption ?? null;
  const [answers, setAnswers] = useState<Answer[]>(() =>
    questions.map(() => ({ choice: null, note: "" })),
  );
  const [note, setNote] = useState("");
  const [confirming, setConfirming] = useState(false);
  // 問いの本文を、書かれたままの文字で出すか。
  const [raw, setRaw] = useState(false);

  const update = (index: number, change: Partial<Answer>) =>
    setAnswers(answers.map((answer, i) => (i === index ? { ...answer, ...change } : answer)));
  const complete =
    questions.length === 0
      ? note.trim() !== "" || adoption !== null
      : answers.every((answer) => answer.choice !== null || answer.note.trim() !== "");

  const send = () =>
    submit({
      answers: questions.map((question, index) => ({
        question: question.question,
        choice: answers[index].choice,
        note: answers[index].note.trim(),
      })),
      note: note.trim(),
      ...(adoption !== null ? { adoption_confirmed: true } : {}),
    });

  if (confirming) {
    return (
      <div className="approval-body">
        <p className="confirm" role="alert">
          この回答で採用を承認します。確定すると取り消せません。
        </p>
        <pre className="command">{adoptionText(adoption)}</pre>
        {failure && (
          <p className="problem" role="alert">
            {failure}
          </p>
        )}
        <div className="actions">
          <button
            type="button"
            className="button button-primary"
            disabled={busy}
            onClick={() => void send()}
          >
            採用を承認して確定
          </button>
          <button
            type="button"
            className="button"
            disabled={busy}
            onClick={() => setConfirming(false)}
          >
            戻る
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className="approval-body">
      <div className="md-view-head">
        <ModeToggle raw={raw} onChange={setRaw} label="問いの表示の形" />
      </div>
      {item.payload_json.summary && <MarkdownBody source={item.payload_json.summary} raw={raw} />}
      {adoption !== null && (
        <>
          <span className="field-label">採用する内容</span>
          <pre className="command">{adoptionText(adoption)}</pre>
        </>
      )}
      {questions.map((question, index) => (
        <fieldset key={index} className="question">
          <legend>
            <MarkdownBody source={question.question} raw={raw} />
          </legend>
          {orderedOptions(question).map((option) => {
            const label = optionLabel(option);
            return (
              <label key={label} className="option">
                <input
                  type="radio"
                  name={`${item.item_id}-${index}`}
                  checked={answers[index].choice === label}
                  onChange={() => update(index, { choice: label })}
                />
                <span>
                  {label}
                  {label === question.recommended && <span className="chip chip-accent">推奨</span>}
                  {optionDescription(option) && (
                    <span className="option-description">{optionDescription(option)}</span>
                  )}
                </span>
              </label>
            );
          })}
          <label className="field">
            <span className="field-label">
              {(question.options ?? []).length > 0 ? "補足・別の案（任意）" : "回答"}
            </span>
            <textarea
              rows={2}
              value={answers[index].note}
              onChange={(event) => update(index, { note: event.target.value })}
            />
          </label>
        </fieldset>
      ))}
      <label className="field">
        <span className="field-label">全体への補足{questions.length > 0 ? "（任意）" : ""}</span>
        <textarea rows={2} value={note} onChange={(event) => setNote(event.target.value)} />
      </label>
      {failure && (
        <p className="problem" role="alert">
          {failure}
        </p>
      )}
      <div className="actions">
        <button
          type="button"
          className="button button-primary"
          disabled={busy || !complete}
          onClick={() => (adoption !== null ? setConfirming(true) : void send())}
        >
          {adoption !== null ? "回答して確認へ" : "回答する"}
        </button>
      </div>
    </div>
  );
}

/** 承認・問い 1 件の、内容と回答の欄。 */
export function ApprovalCard(props: CardProps) {
  const { item, threadTitle } = props;
  // 開いている間に内容が書き換わったら、古い内容への回答にならないよう、確かめ直してもらう。
  const [seenVersion, setSeenVersion] = useState(item.version);
  const updated = item.version !== seenVersion;
  return (
    <article className="approval">
      <header className="approval-head">
        <span className="tag">{item.kind === "question" ? "問い" : "ツールの許可"}</span>
        <h3>{item.payload_json.title ?? "（題なし）"}</h3>
        {threadTitle && <span className="card-sub">{threadTitle}</span>}
      </header>
      {updated ? (
        <div className="approval-body">
          <p className="confirm" role="alert">
            この項目は内容が更新されました。前の内容への回答は無効です。
          </p>
          <div className="actions">
            <button type="button" className="button" onClick={() => setSeenVersion(item.version)}>
              新しい内容を見る
            </button>
          </div>
        </div>
      ) : item.kind === "tool_permission" ? (
        <ToolPermission key={item.version} {...props} />
      ) : (
        <QuestionForm key={item.version} {...props} />
      )}
    </article>
  );
}

const MODE_OPTIONS: [ApprovalMode, string, string][] = [
  ["request_review", "Request Review", "すべての操作を確認します（規則が通す操作も含む）。"],
  ["default", "Default", "危険な操作の一覧に当たるものだけを確認します。"],
  [
    "auto",
    "Auto",
    "この PC の中で完結する操作（作業フォルダの外への書き込みと移動、解決できないパス、外の DB ファイル）は確認せずに通します。作業フォルダと専用の一時フォルダの外への破壊的削除は拒否します。作業フォルダ内や対象不明の rm -rf・評価できないコマンド・通信・秘密のファイルなどは確認します。push はどのモードでも拒否します。",
  ],
  [
    "turbo",
    "Turbo",
    "作業フォルダ内の rm -rf や通信は原則通します。作業フォルダと専用の一時フォルダの外への破壊的削除は拒否し、対象が不明なら確認します。プロジェクト指定の操作も確認します。守っているデータ領域への直接の操作と push は拒否します。",
  ],
  [
    "full_access",
    "Full Access",
    "確認を一切出さずに通します。守っているデータ領域への直接の操作、範囲外への破壊的な削除、push は、コマンドからそうだと分かる場合だけ拒否します。",
  ],
];

/**
 * コマンド実行の承認モードの切替。
 * どのモードでも、規則が拒否する操作（守っているデータ領域への直接の操作など）は拒否のまま。
 */
export function ApprovalModeSwitch({
  mode,
  onChanged,
}: {
  mode: ApprovalMode | null;
  onChanged: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  if (mode === null) return null;
  const change = async (next: ApprovalMode) => {
    setBusy(true);
    setFailed(false);
    try {
      await setApprovalMode(next);
      onChanged();
    } catch {
      setFailed(true);
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="approval-mode" aria-label="コマンド実行の承認モード">
      <label className="switch-row">
        <span className="switch-label">承認モード</span>
        <select
          className={`approval-mode-select mode-${mode}`}
          value={mode}
          disabled={busy}
          onChange={(event) => void change(event.target.value as ApprovalMode)}
        >
          {MODE_OPTIONS.map(([value, label]) => (
            <option key={value} value={value}>
              {label}
            </option>
          ))}
        </select>
      </label>
      <p className="hint">{MODE_OPTIONS.find(([value]) => value === mode)?.[2]}</p>
      {failed && (
        <p className="problem" role="alert">
          切り替えられませんでした。
        </p>
      )}
    </section>
  );
}
