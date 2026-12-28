// サーバーの記号を、画面の言葉にする。内部の名前は、画面に出さない。
import { visible } from "./permit.ts";
import type { Link } from "./types.ts";

const table = (words: Record<string, string>) => (name: string | null | undefined) => (name ? (words[name] ?? name) : "決まっていない");
/** サーバーが後から増やすかもしれない記号。知らないものは、`other` と出す。 */
const closed = (words: Record<string, string>, other: string) => (name: string | null | undefined) => (name && Object.hasOwn(words, name) ? words[name] : other);

export const holdWords = table({
  stopped: "停止した", recovery: "起動後の確認待ち", usage_limit: "利用上限", confirm_send: "送ってよいかの確認待ち",
  materials: "必要な材料を取得できない", too_large: "上限に収まらない", cannot_start: "起動できない", round_trip: "往復の上限",
  frozen: "作業場所が凍結された", actor_pending: "担当の登録待ち",
});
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
/** 依頼や質問の後の知らせ。本文は、前に届いた依頼のもの。 */
export const ABOUT_A_LETTER = ["reminder", "silent", "halted", "closed", "withdrawn", "undelivered"];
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
export const noticeWords = closed({
  turn_ended: "応答が途中で終わった", push_ended: "pushが終わった", push_not_scanned: "pushを調べられず、取り下げた", process_remains: "前のプロセスを止められない",
  mismatch: "会話の記録が食い違っている", limit_not_resumed: "利用上限の後、自動では続けなかった", cannot_start: "起動できない", too_large: "渡すものが上限に収まらない",
  confirm_send: "送ってよいか確かめられない", agent: "エージェントからの知らせ", left_behind: "CLIを閉じて、裏の処理が失われた",
  rescued: "固まっていたものを片付けた", self_stopped: "停止中に始まった応答を止めた", value_file_unread: "会話で開いたものの記録を読めない", owner_failed: "会話の受け持ちが、異常に終わった",
  repository_replaced: "作業場所が、別のリポジトリに替わった", freeze_incomplete: "凍結を、一部の場所に付けられない", freeze_left: "凍結の設定が、解除した場所に残っている", worktree_left: "作りかけの作業場所が残っている",
  round_trip: "往復が上限に達した", cycle: "依頼が、輪になって待っている", restored: "控えから戻した",
  provider_switched: "利用上限で、プロバイダを替えた", provider_not_switched: "利用上限の後、プロバイダを替えなかった",
  actor_refused: "担当の登録を断られた", actor_free: "担当を登録できた",
  task_unchecked: "WMHのTaskを確かめ直せない", ruling_without_talk: "WMHかKBPで決まったことを届ける会話がない", awaited_hidden: "待っている答えは、会話に届かない", decision_not_made: "下した判断が、行われなかった", erased_unchecked: "消した会話を元にした記録を、調べられなかった", erased_files_left: "消した会話の一時ファイルが、まだ残っている", erasure_unfinished: "文字列を、まだ消し終えていない製品がある", decisions_lost: "送った判断が、相手の記録から消えた", actor_lost: "会話の担当が、WMHから消えた", ruling_hidden: "WMHかKBPで決まったことがあるが、会話には届けられない", ruling_vanished: "会話に届けた判断が、記録に残っていない", awaited_lost: "会話が待っていたものが、なくなっている", outside_lost: "前に開けた資料や知識が、失われた可能性がある",
  restored_unread: "控えから戻した後の確かめが終わるまで、会話を止めている", restored_unsure: "控えから戻した後に、確かめ直せないものがあるので、この会話を止めている", values_unconfirmed: "控えから戻した後に、確かめ直せない値がある", values_late: "公開範囲の変化を、送る前に確かめ直せなかった",
  source_redacted: "渡したものが、WMHかKBPで消された", source_lost: "渡したものの実体が失われた",
  backup_failed: "今日の控えを作れなかった", backup_partial: "WMHかKBPの、今日の控えを取れなかった", backup_unusable: "使えない控えがある（自動では消さない）", backup_broken: "壊れて移したDBが残っている（自動では消さない）",
}, "お知らせ（この画面が知らない種類）");

/** 知らせの見出し。送れないと分かって止めたときは、「確かめられない」と言わない。 */
export function noticeTitle(kind: string, body: unknown): string {
  const known = typeof body === "object" && body !== null && (body as { known?: unknown }).known === true;
  return kind === "confirm_send" && known ? "送れないものがあるので、止めた" : noticeWords(kind);
}

const PROVIDERS: Record<string, string> = { claude: "Claude", codex: "Codex", agy: "agy" };
export const providerName = closed(PROVIDERS, "決まっていない");
/** 値（`ai`）に書かれたプロバイダの呼び名。知らない名前は、そのまま出す */
export const aiName = (name: string) => (Object.hasOwn(PROVIDERS, name) ? PROVIDERS[name] : visible(name));

/** サーバーが書いた文の「Turn 12」と、プロバイダの名前を、画面の言い方にする。 */
export const readable = (text: string) =>
  text.replace(/ ?Turn (\d+)〜(\d+) ?/g, "$1〜$2番").replace(/ ?Turn (\d+) ?/g, "$1番").replace(/ ?\b(claude|codex)\b ?/g, (_, name: string) => providerName(name));

const NOT_RESUMED = closed({ no_time: "戻る時刻が分からない", in_a_row: "続けて上限に当たった", unknown: "利用枠を読めない" }, "わけは分からない");
const PRODUCT = closed({ wmh: "WMH", kbp: "KBP" }, "つないだ製品");
/** 製品の名前。知らないものも、記号のまま出さない。 */
export const productName = (name: unknown) => PRODUCT(typeof name === "string" ? name : null);
/** 組に欠けている控えのわけ。 */
export const lackWords = closed({
  unavailable: "届かない", product_mismatch: "版が合わない", unknown: "返事がなく、取れたか分からない", no_data: "データが、まだない", busy: "ほかの操作が使っている",
  refused: "断られた", no_actor: "自動処理の担当が、まだない", stopped: "取る前に止まった",
}, "返事を読めない");
const BACKUP_FAILED = closed({
  no_space: "空きが足りない", cannot_read: "読めない", cannot_write: "書けない", damaged: "壊れている", busy: "ほかの操作がデータを使っている",
}, "中で誤りが起きた");

/** 知らせの本文。言うことがなければ `null`。相手が書いた文が混ざるので、見えない文字は印にする。 */
export function noticeText(kind: string, body: unknown): string | null {
  const said = noticeSaid(kind, body);
  return said === null ? null : visible(said.replace(/\r\n/g, "\n"));
}

function noticeSaid(kind: string, body: unknown): string | null {
  const of = (typeof body === "object" && body ? body : {}) as Record<string, unknown>;
  const text = (name: string) => (typeof of[name] === "string" ? (of[name] as string) : null);
  const turn = typeof of.turn === "number" ? `${of.turn}番` : "応答";
  switch (kind) {
    case "agent":
      return text("text");
    case "cannot_start":
    case "too_large":
    case "confirm_send": {
      const why = text("why");
      return why && readable(why);
    }
    case "task_unchecked":
      return "前に渡した版で続けた。";
    case "ruling_without_talk":
      return `${text("title") ? `「${text("title")}」` : "題は取得できない"}${text("ref") ? `（${text("ref")}）` : ""}`;
    case "awaited_hidden":
      return "会話が答えを待っているものは、どのプロバイダにも送れない。答えが出ても、会話には届かない。";
    case "decisions_lost":
      return `${PRODUCT(text("product"))}を控えから戻したため、${of.count ?? ""}件が残っていない。今の様子を見て、送り直すか、送らないかを決める。`;
    case "actor_lost":
      return `${text("actor") ?? ""}。WMHを控えから戻したため、残っていない。登録し直しても別の担当になるので、担当を替えて続ける。`;
    case "erasure_unfinished": {
      const left = Array.isArray(of.products) ? of.products.map((one) => (one?.product === "acz" ? "ACZ" : PRODUCT(one?.product))) : [];
      return `${left.join("、")}。文字列は残していないので、もう一度入れて続ける。`;
    }
    case "erased_files_left":
      return "使用中で、消せなかった。1時間ごとと、始めたときに、また消す。";
    case "erased_unchecked": {
      const all: { product?: string; why?: string | null }[] = Array.isArray(of.unread) ? of.unread : [];
      return `${all.map((one) => `${PRODUCT(one.product ?? "")}（${one.why ?? "わけは分からない"}）`).join("、")}。その会話を元にした記録か、写した抜粋が残っているかもしれない。`;
    }
    case "decision_not_made":
      if (text("what") === "actor.retire") return `担当（${text("ref") ?? ""}）を「活動の終わり」にできなかった。会話の保管は済んでいる。WMHで見直す。`;
      return `${text("ref") ?? ""}。${({ conflict: "見た後に、内容が変わっていた。見直して、決め直す", missing: `結果が分からないまま、${PRODUCT(text("product"))}が控えから戻った。今の様子を見て、まだなら決め直す` } as Record<string, string>)[text("state") ?? ""] ?? `${PRODUCT(text("product"))}に断られた`}。`;
    case "ruling_hidden":
      return `${text("ref") ?? ""}。どのプロバイダにも送れないので、会話には渡さない。中身は、WMHかKBPで見る。送れるようにすると、届く。`;
    case "ruling_vanished":
      return `${text("ref") ?? ""}。${PRODUCT(text("product"))}を控えから戻したため、残っていない。要るなら、もう一度決める。`;
    case "awaited_lost":
      return `${text("ref") ?? ""}。控えから戻したときに、失われた可能性がある。待つのをやめたので、要るなら、出し直す。`;
    case "outside_lost": {
      const items: { ref?: string; title?: string | null; at?: string }[] = Array.isArray(of.items) ? of.items : [];
      const shown = items.map((one) => `${one.title ? `「${one.title}」` : ""}${one.ref ?? ""}${one.at ? `（${time(one.at)}に確かめた）` : ""}`);
      return `${PRODUCT(text("product"))}を控えから戻した後、${of.count ?? ""}件を開けない：${shown.join("、")}。${of.shut ? `うち${of.shut}件は、公開範囲を変えた記録があるので、どのAIにも送らない。` : ""}`;
    }
    case "value_file_unread":
      return "会話で何を開いたかが分からないので、今のプロバイダのほかには送れない。";
    case "turn_ended":
      return `${turn}が、途中で終わった。`;
    case "provider_switched":
      return `${turn}で${providerName(text("from"))}の利用上限に達したので、${providerName(text("to"))}に替えて続けた。`;
    case "provider_not_switched":
      return `${turn}の後、代わりのプロバイダには送れないか、送ってよいか確かめ直せない内容があるので、替えなかった。`;
    case "limit_not_resumed":
      return `${turn}の後、自動では続けない。わけ：${NOT_RESUMED(text("why"))}。`;
    case "backup_partial": {
      const all = Array.isArray(of.products) ? of.products : [];
      return `${all.map((one) => `${productName(one?.product)}：${lackWords(one?.why)}${typeof one?.said === "string" ? `（${one.said}）` : ""}`).join("。")}。ACZの控えは作れている。1時間ごとに、足りない分だけを取り直す。`;
    }
    case "backup_failed":
      return `わけ：${BACKUP_FAILED(text("why"))}。`;
    case "restored_unread":
      return `${PRODUCT(text("product"))}の値を、まだ読み直せていない。控えの後に送れなくなったものを、送ってしまうおそれがあるので止めている。使えるようになると、自動で続ける。`;
    case "restored_unsure":
      return `${PRODUCT(text("product"))}の${of.count ?? ""}件を、今は確かめられない：${Array.isArray(of.refs) ? of.refs.join("、") : ""}。この会話の元に入っている。確かめられると、自動で続ける。`;
    case "values_unconfirmed":
      return `${PRODUCT(text("product"))}の${of.count ?? ""}件は、なくなっているか扱えない。${text("oldest") ? `${time(text("oldest")!)}から後の、` : ""}控えの前に確かめた値を使う。`;
    case "values_late":
      return `${PRODUCT(text("product"))}の${typeof of.count === "number" ? `${of.count}件を、まだ確かめ直せていない。` : "分を、まだ確かめ直せていない（残りの数は分からない）。"}${text("checked_at") ? `最後に読み終えたのは${time(text("checked_at")!)}。` : "まだ一度も読み終えていない。"}その時の値で送った。送れなくなったものが、渡ったかもしれない。読み終えるまで、自動で読み直し続ける。相手がいつ答えるかは分からない。`;
    case "source_redacted":
      return `${text("ref") ?? ""}。渡したか開いた応答が${of.count ?? ""}件ある。題と、届けた知らせの文は消した。発言の中の写しは、秘密の消去で消す。`;
    case "source_lost":
      return `${text("ref") ?? ""}。渡したか開いた応答が${of.count ?? ""}件ある。会話の中の写しは残る。`;
    case "restored":
      return `${text("backup_at") ? time(text("backup_at")!) : "前"}の控えから戻した。${restoreLost(of)}${of.unsure ? "控えの後に消したものと送れなくしたものが、すべては分からない。" : ""}${Array.isArray(of.changed) && of.changed.includes("path_rules") ? "送らない場所の、控えの後に厳しくしたものが失われた。会話を続ける前に登録し直す。登録し直せば、前に読んだ会話にも効く。" : ""}`;
    default:
      return null;
  }
}

/** 戻して失われたACZの分と、ここには出ない分 */
function restoreLost(of: Record<string, unknown>): string {
  const count = (name: string) => (of[name] as { count?: number } | undefined)?.count ?? 0;
  const lost = [
    count("lost_threads") && `会話${count("lost_threads")}件`,
    count("lost_turns") && `会話の中の番号の抜け${count("lost_turns")}か所（その場所に印がある）`,
    count("lost_results") && `操作の結果${count("lost_results")}件`,
  ].filter(Boolean).join("、");
  return `${lost ? `ACZで失われたもの：${lost}。` : ""}WMHとKBPも一緒に戻したときに失われる分は、ここにも \`acz backup restore --dry-run\` にも出ない。`;
}

export const workWords = table({ look: "凍結の前の調べ", freeze: "凍結", thaw: "解除", check: "凍結の確かめ", push: "pushの確かめ直し" });
export const workStepWords = table({ stopping: "会話が終わるのを待っている", banning: "OSの設定を付けている" });

export const time = (at: string) => new Date(at).toLocaleString("ja-JP", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
export const json = (value: unknown) => (typeof value === "string" ? value : JSON.stringify(value, null, 1));

/** 今日なら時刻、昨日なら「昨日」、ほかは日付。 */
export function clock(at: string | null | undefined, now = new Date()): string {
  const when = new Date(at ?? "");
  if (Number.isNaN(when.getTime())) return "時刻は取得できない";
  const days = Math.round((new Date(now).setHours(0, 0, 0, 0) - new Date(when).setHours(0, 0, 0, 0)) / 86_400_000);
  if (days === 0) return when.toLocaleTimeString("ja-JP", { hour: "2-digit", minute: "2-digit" });
  if (days === 1) return "昨日";
  return days === -1 ? time(at!) : when.toLocaleDateString("ja-JP", { month: "numeric", day: "numeric" });
}

// 題と、担当、作業場所、役割の名前は、エージェントも書けるので、出すときは見えない文字を印にする。入力欄の元の値には使わない
export const nameOf = (talk?: { title: string | null }) => (talk ? visible(talk.title ?? "題のない会話") : "取得できない会話");
export const shownName = (name: string | null | undefined, missing: string) => (name === null || name === undefined ? missing : visible(name));

/** 担当を選ぶ欄の呼び名。名前が取得できなくても、どれかは見分けられるようにする。 */
export function actorWords({ ref, name, last }: { ref: string; name: string | null; last?: string }): string {
  if (name !== null) return visible(name);
  return `名前は取得できない（末尾 ${visible(ref.slice(-6))}${last ? `、最後に使った ${time(last)}` : ""}）`;
}

/** CLIの様子。 */
export function cliWords(link: Link | null): string {
  if (!link) return "CLIは閉じている";
  const running = link.running === null ? "裏の処理（数は取得できない）" : `裏の処理 ${link.running}件`;
  const kept = link.kept === "working" ? running : link.kept === "booked" ? "後で始める予約あり" : link.kept === "unknown" ? "裏の処理が残っているか分からない" : "";
  const now = { idle: "CLIは開いている", answering: "応答中", stopping: "止めている途中", closing: "CLIを閉じている" }[link.now] ?? "CLIは開いている";
  return kept ? `${now} ・ ${kept}` : now;
}

/** 道具を種類に分けて数える。名前はプロバイダごとに違うので、当てはまらなければ「そのほか」。 */
export function toolWords(names: string[]): string {
  const kind = (name: string) =>
    /bash|shell|command|exec|run/i.test(name) ? "コマンド" : /edit|write|patch|replace|create|delete/i.test(name) ? "書き換え" : /read|grep|glob|search|list|view|^ls$/i.test(name) ? "読む" : "そのほか";
  const counts = new Map<string, number>();
  for (const name of names) counts.set(kind(name), (counts.get(kind(name)) ?? 0) + 1);
  return `道具を${names.length}回使った（${[...counts].map(([label, count]) => `${label} ${count}`).join("、")}）`;
}

/** 現在地の欄。`about` は、項目に添えるものの言い方。添えない欄は `null`。 */
export const NOTE_KINDS: { kind: string; label: string; about: string | null }[] = [
  { kind: "goal", label: "目的", about: null },
  { kind: "decided", label: "決まったこと", about: "記録先" },
  { kind: "open", label: "未決", about: "何を待っているか" },
  { kind: "next", label: "次の一手", about: null },
  { kind: "avoid", label: "触れてはいけないこと", about: null },
  { kind: "see", label: "参照先", about: "どんなときに開くか" },
];

/** 送れない元の一つ。届いたものなら `kind` がある。 */
export const sourceWords = ({ turn, title, kind, opened }: { turn: number; title: string; kind?: string; opened?: boolean }) => {
  if (kind) return `${turn}番　${inputWords(kind)}「${visible(title)}」`;
  return `${turn}番　${opened ? "エージェントが読んだ" : "渡した"}「${visible(title)}」`;
};

/** 値を確かめ直せなかったもの。取り消されたのではなく、分からない。 */
export const unconfirmedWords = ({ product, count, oldest }: { product: string; count: number; oldest: string | null }) =>
  `${product.toUpperCase()}の${count}件は、今の値を確かめられない。最後に確かめた値で見ている（${oldest ? `いちばん古いのは${time(oldest)}` : "いつ確かめたかは分からない"}）。`;

/** 番号の並びを「9番、10番」の形にする。 */
export const numberWords = (all: number[]) => all.map((no) => `${no}番`).join("、");

export const kb = (bytes: number) => (bytes / 1024).toFixed(1);
