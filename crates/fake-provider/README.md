# acz-fake-provider

試験で、本物の `claude`、`codex`、`agy` の代わりに動く偽の CLI（`fake-claude`、`fake-codex`、`fake-acp`）。配布しない。本物のプロバイダも、外への通信も呼ばない（`run` に書いたコマンドは実行する）。

## 使い方

- 環境変数 `ACZ_FAKE_SCRIPT` に台本の場所を渡すか、作業フォルダに `fake-cli.jsonl` の名前で置く（サーバーを通すとき）。どちらもなければ、わけを標準エラーに出して終わる（agy の `usage` は、台本がなくても答える）。
- 会話の番号は、ほかのどの会話とも重ならない。決まった番号にしたいときは、環境変数 `ACZ_FAKE_SESSION` に頭を渡すと、`<頭>-<何回目に開いたか>` になる。
- 記録は `<台本>.records/`（`ACZ_FAKE_RECORD_DIR` で変更）の `launch-001/` から、起動ごとに 1 件 1 ファイルで残る。鍵は伏せる。
- ほかのクレートの試験では、`binary("fake-claude")` が実行ファイルの場所を返し、`harness` が台本と記録を扱う。

```rust
use acz_fake_provider::harness::Script;

let script = Script::new().then("await_input").then("ack").then("hold");
let (env, records) = script.write(dir); // env を偽の CLI に渡して起動する
// …入力を送った後、3 行目に来たら外から強制終了する
records.wait_line(script.line()).kill();
```

`wait_line`（行に来た）、`wait_done`（行を終えた）、`wait_do`（動きに来た）は、20 秒（`within` で変更）を超えるか、台本の誤りが記録されると、そこまでの記録を見せて落ちる。`launch(n)` は起動を絞り、`of(kind)` は記録を読む。

## 台本

JSON Lines。1 行に 1 つの動きを `{"do": "<名前>", …}` で書く。知らない動きや欄、そのプロバイダにない動きがあれば、始める前に行の番号を示して止まる。台本を終えた後は、標準入力が閉じるまで待つ。

| `do` | 欄（`?` は省略可） | 動き |
|---|---|---|
| `await_input` | `silent?` | 次の入力を待ち、応答を始める。`silent` は受け取ったことも出さない |
| `ack` | `inputs?` | 受領を返す（agy にはない）。`inputs` は届いた順の番号（1 から） |
| `say` | `text` か `chunks` | 話す |
| `tool` | `command` か `path`、`output?`、`error?` | 許可を求めずに、道具を使った結果を出す |
| `ask` | `command` か `path` か `mcp`（Codex、`<サーバー>/<道具>`）、`even_if_hook_allows?`（Claude）、`outside?`（Codex、囲いの外で動かしたいわけ） | 許可を求める |
| `on_allow` `on_deny` `end` | | `ask` のすぐ後に置く分岐 |
| `run` | `argv` | コマンドを実際に実行する（渡された環境のまま、シェルなし）。`<` で始まる語は、残りの名前のファイルの中身に替える |
| `usage` | `input_tokens`、`output_tokens`、`cached_tokens?`、`context_window?` | 使用量 |
| `quota` | `used_percent`、`resets_at` | 利用枠の知らせ（agy にはない） |
| `limit` | `resets_at?` | 上限に達して、応答が失敗で終わる |
| `compact_begin` `compact_end` | `failed?`（end） | 圧縮（agy にはない） |
| `steer_policy` | `mode`（`accept` `reject` `silent`）、`message?` | 差し込みの扱い（Codex） |
| `self_start` | | 入力なしで応答を始める（Claude） |
| `background` | `running` | 裏で動いている処理の一覧が変わった（Claude） |
| `book` | `cancel?` | 後で自分から始める予約を作る。`cancel` なら消す。裏の処理の一覧には出ない（Claude） |
| `complete` | `inputs?`、`wrong_id?`、`status?`（`completed` `failed` `interrupted`） | 完了の知らせ。`wrong_id` は違う番号で、状態は変えない |
| `safety_stop` | `message?`、`status?`（`failed` `completed`） | 安全の仕組みによる打ち切り（Codex） |
| `wait` | `ms` か `file` | 時間か、ファイルができるまで待つ |
| `hold` | | 強制終了、中断、標準入力が閉じるまで止まる |
| `stderr` | `text` | 標準エラーに出す |
| `exit` | `code?` | そこで終わる（落ちる） |
| `options` | `lifecycle?`（Claude）、`ignore_interrupt?`、`rollout?`（Codex。`false` なら、応答の終わりを会話の記録に書かない） | 版の違いと、中断に応じないこと |
| `launch` | `n` | ここからは `n` 回目に開いた会話だけ。最初の `launch` より前は毎回 |

台本に書かなくても起きること：

- 応答中に届いた入力は、すぐ受け取りを知らせる（Claude の `queued`、`turn/steer` の返事）。読むのは `ack`。Codex は、圧縮の間の差し込みを断る。
- 中断の要求では、応答を中断で終え、次の `await_input` まで飛ばす。待っていた回答は捨てる。
- 再開と分岐は、記録のフォルダの会話を使う。agy は過去の発言を流し直す。指示は、再開では替わらず圧縮で替わる（agy は再開で替わる）。効いている指示は `turn` の記録に残る。
- `ask` の直後（`on_allow` を挟んでもよい）の `run` は、許可を求めたコマンドの実行になる。拒否されたら実行しない。その他の `run` と `tool` は、許可を求めずに動いた形になる。
- Claude に `initialize` で `PreToolUse` を登録すると、`tool`、`ask`、`run` の前に `hook_callback` を出して待つ。拒否なら道具を動かさない。許可なら `can_use_tool` を出さない。`ask` か判断なしなら、`ask` だけが `can_use_tool` に進む。

Codex の設定：記録のフォルダに `user-config.json` を置くと、利用者の設定の代わりになる。`config/read` は、それに `-c` の引数を重ねた値を返す。`fixed` に書いた設定は、引数より強い。`forced` に書いた値（`approvalPolicy` など）は、会話を開くときに渡した値に代わって効く。`plugin_mcp` に並べた名前は、設定に出ないのに動く MCP になる。再開すると、前の応答の使用量を、その番号のまま届け直す。`usage_after_start` が `true` なら、会話を開いた直後ではなく、`turn/start` の返事の前に届ける。

agy の設定：同じ場所の `user-config.json` に、`mode`（始めのモード）、`stuck`（`true` なら、モードを変えられない）、`no_prompt`（`true` なら、指示欄に対応しない版）を書ける。

## 例

ふつうの 1 往復：

```jsonl
{"do":"await_input"}
{"do":"ack"}
{"do":"say","chunks":["こん","にちは"]}
{"do":"complete"}
```

差し込みが読まれずに終わり、次の応答が始まる（Claude。3 行目の後に 2 つ目の入力を送る）：

```jsonl
{"do":"await_input"}
{"do":"ack"}
{"do":"say","text":"最後の文章"}
{"do":"await_input"}
{"do":"complete"}
{"do":"ack"}
{"do":"say","text":"追加への返事"}
{"do":"complete"}
```

受領の前に落ちる（Claude は `queued` だけが出る。何も出さない形は、1 行目に `"silent":true`）：

```jsonl
{"do":"await_input"}
{"do":"exit","code":1}
```

## 実物と違う所、確かめていない所

- どの知らせも、欄は一部だけ。Claude の `stream_event` は本文の差分だけ。
- Claude は `--replay-user-messages` がなくても `isReplay` を出し、`control_response` を折り返さない。
- フックは、`matcher` のない `PreToolUse` 1 つだけ。ほかの登録はエラーにする。実物では、フックが許可しても、出力先を変えるコマンドで `can_use_tool` が続いた（`even_if_hook_allows` で再現する）。
- 未確認：フックの `ask` の答え（`tool` と `run` はそのまま動かす。実物は問い合わせる可能性がある）、回答を待つ間の中断で実物が出す知らせ（偽物は何も出さない）。
- Codex のコマンドは、シェルで包まない。実物は PowerShell で包んで届く。
- Codex の打ち切りは、`task_complete` が会話の記録の形（`thread.path` に書き足す）で、app-server の知らせ（`failed` と `cyberPolicy`、または正常に見える `completed`）は未確認。
- 未確認：上限に達したときの形（特に agy）、圧縮の失敗、Codex の読まれなかった差し込み（偽物は捨てる）、agy の `session/fork`。
