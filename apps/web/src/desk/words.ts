// サーバーの記号を、画面の言葉にする。知らない記号は、そのまま出す。

const table = (words: Record<string, string>) => (name: string | null | undefined) => (name ? (words[name] ?? name) : "決まっていない");

export const holdWords = table({
  stopped: "停止した", recovery: "起動後の確認待ち", usage_limit: "利用上限", confirm_send: "送ってよいかの確認待ち",
  materials: "必要な材料を取得できない", too_large: "上限に収まらない", cannot_start: "起動できない", round_trip: "往復の上限",
  frozen: "作業場所が凍結された", actor_pending: "担当の登録待ち",
});
/** もとのわけがなくなるまで、利用者にも外せないもの。 */
export const FIXED = ["materials", "too_large", "frozen"];

export const turnWords = table({ waiting: "待ち", sent: "応答中", completed: "完了", interrupted: "中断", unknown: "届いたか分からない" });
export const whyWords = table({
  stopped: "停止した", usage_limit: "利用上限", safety: "安全の仕組みで打ち切られた", failed: "失敗した", process_exit: "CLIが終わった",
  planned_stop: "サーバーを止めた", silent_twice: "続けて、何も出さずに終わった", server_crash: "サーバーが落ちた", decided: "利用者が決めた", withdrawn: "取り下げた",
});
export const linkWords = table({ idle: "CLIは待機中", answering: "応答中", stopping: "止めている途中", closing: "CLIを閉じている" });
export const keptWords = table({ working: "裏の処理が動いている", booked: "後で始める予約がある", unknown: "裏の処理が残っているか分からない" });
export const inputWords = table({
  user: "あなた", resume: "再開", push: "pushの結果", request: "ほかの会話からの依頼", question: "ほかの会話からの質問", reply: "ほかの会話からの返信",
  notice: "ほかの会話からの連絡", withdrawn: "依頼か質問の取り下げ", reminder: "催促", silent: "返信がない知らせ", halted: "相手の応答が止まった知らせ",
  closed: "依頼か質問が終わった知らせ", undelivered: "返信を届けられなかった知らせ",
});
export const kindWords = table({ run: "コマンドの実行", tool: "道具", external: "外に影響する操作", push: "push", ask: "質問" });
export const approvalWords = table({ waiting: "答え待ち", allowed: "許した", denied: "断った", withdrawn: "取り下げられた" });
export const sendWords = table({ sending: "送っている", sent: "送り先に届いた", failed: "送らなかった", unknown: "届いたか分からない" });
export const stepWords = table({ new: "新しく作る", forward: "進める", forced: "強制で置き換える", delete: "削除する", rejected: "断る" });
export const findingWords = table({
  absolute_path: "絶対パス", key: "鍵らしい文字列", database: "DBのファイル", conversation: "会話の記録", personal: "登録した語",
  video: "動画に由来する語", author_address: "許していない作者のアドレス", more_findings: "見つけたもの",
  binary: "調べていない（二進）", too_large: "調べていない（大きすぎる）", over_total: "調べていない（合計の上限）",
  stored_elsewhere: "調べていない（実体が別の場所）", submodule: "調べていない（部分モジュール）", unknown_encoding: "英数字だけ調べた（文字の種類が不明）",
  not_here: "調べていない（手元にない）", not_commit: "調べていない（コミットでない）", more_unscanned: "調べていない",
});
export const audienceWords = table({ public: "公開", private: "非公開", local: "このPCだけ" });
export const policyWords = table({ confirm: "確認する", listed: "決めたブランチとタグだけ", deny: "禁止" });
export const modeWords = table({
  request_review: "すべて確認", default: "危険な操作を確認", auto: "このPCの中は確認しない", turbo: "通信も確認しない", full_access: "必ず確認するもののほかは通す",
});
export const noticeWords = table({
  turn_ended: "応答が途中で終わった", push_ended: "pushが終わった", push_not_scanned: "pushを調べられず、取り下げた", process_remains: "前のプロセスを止められない",
  mismatch: "会話の記録が食い違っている", limit_not_resumed: "利用上限の後、自動では続けなかった", cannot_start: "起動できない", too_large: "渡すものが上限に収まらない。作業を分けるか、指示を縮めるか、上限を変えると、もう一度試す", confirm_send: "会話の内容か、届いたものを、送ってよいか確かめられない", agent: "エージェントからの知らせ", left_behind: "CLIを閉じて、裏の処理が失われた",
  rescued: "固まっていたものを片付けた", self_stopped: "停止中に始まった応答を止めた", value_file_unread: "会話で何を開いたかの記録を読めない。今のプロバイダのほかには送れない", owner_failed: "会話の受け持ちが、異常に終わった",
  repository_replaced: "作業場所が、別のリポジトリに替わった", freeze_incomplete: "凍結を、一部の場所に付けられない", freeze_left: "凍結の設定が、解除した場所に残っている", worktree_left: "作業場所を作る途中で止まり、作りかけのフォルダとブランチが残っている",
  task_unchecked: "WMHのTaskを確かめ直せないので、前に渡した版で続けた", provider_switched: "利用上限のため、プロバイダを替えた", provider_not_switched: "利用上限になったが、送れないものか、確かめ直せないものがあるので、プロバイダを替えなかった",
  ruling_without_talk: "WMHかKBPで決まったことを届ける会話がない", awaited_hidden: "会話が答えを待っているものは、どのプロバイダにも送れない。答えが出ても、会話には届かない",
  round_trip: "往復が上限に達した", cycle: "依頼が、輪になって待っている",
  backup_failed: "今日の控えを作れなかった", backup_unusable: "使えない控えがある（自動では消さない）", backup_broken: "壊れて移したDBが残っている（自動では消さない）",
});
export const workWords = table({ look: "凍結の前の調べ", freeze: "凍結", thaw: "解除", check: "凍結の確かめ", push: "pushの確かめ直し" });
export const workStepWords = table({ stopping: "会話が終わるのを待っている", banning: "OSの設定を付けている" });

export const time = (at: string) => new Date(at).toLocaleString("ja-JP", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
export const json = (value: unknown) => (typeof value === "string" ? value : JSON.stringify(value, null, 1));
