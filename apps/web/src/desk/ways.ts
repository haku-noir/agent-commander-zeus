// 「仕事」の画面から送る操作の名前。「あなたの番」なども同じ言葉で出すので、何も読み込まない所に置く。
export type Way =
  | "question.ask" | "task.add" | "goal.add" | "question.edit" | "task.edit" | "goal.edit" | "task.ready" | "goal.start" | "goal.assess"
  | "task.cancel" | "task.reopen" | "task.correct" | "goal.abandon" | "goal.reopen" | "question.withdraw" | "question.reopen";

/** ボタンの言葉と、押すと起きること */
export const WAYS: Record<Way | "grant.give" | "grant.revoke" | "visibility" | "run.settle", [string, string]> = {
  "question.ask": ["問いを起票する", "新しい問いを作る。"],
  "task.add": ["作業を起票する", "新しい作業を作る。"],
  "goal.add": ["目標を起票する", "新しい目標を作る。"],
  "question.edit": ["直す", "直した項目だけを送る。"],
  "task.edit": ["直す", "直した項目だけを送る。"],
  "goal.edit": ["直す", "直した項目だけを送る。"],
  "task.ready": ["依頼できるようにする", "担当が引き受けられるようになる。"],
  "goal.start": ["始める", "目標に取り組み始める。"],
  "goal.assess": ["条件を評価する", "選んだ条件の評価を記録する。前の評価は、履歴に残る。"],
  "task.cancel": ["中止する", "作業は終わりになる。子の作業も一緒に中止する。"],
  "task.reopen": ["やり直す", "中止した作業を、下書きに戻す。"],
  "task.correct": ["受け入れを訂正する", "受け入れを取り消して、作業を進行中に戻す。"],
  "goal.abandon": ["取り下げる", "目標は終わりになる。"],
  "goal.reopen": ["やり直す", "目標を、もう一度取り組み中にする。"],
  "question.withdraw": ["取り下げる", "問いは終わりになる。答えは待たない。"],
  "question.reopen": ["開き直す", "問いを、もう一度答え待ちにする。"],
  "grant.give": ["任せる", "選んだことを、相手ができるようになる。"],
  "grant.revoke": ["取り消す", "相手は、任されたことができなくなる。"],
  visibility: ["公開範囲を変える", "送ってよいAIと、外への公開を変える。"],
  "run.settle": ["不明にする", "止まったままの実行を、結果の分からないものとして締める。"],
};
