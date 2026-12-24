# acz-server

サーバー。設計は `docs/DETAIL.md` 4章「サーバーの始まりと終わり」と11章。新しい形は `src/desk/` にあり、実行ファイルは `acz-server-desk`。

| 場所 | 受け持つこと |
|---|---|
| `run.rs` | 始める順、始め直し、止める順 |
| `scene.rs`、`env.rs`、`keys.rs` | 会話の開き方、渡す環境変数、会話の鍵 |
| `gate.rs`、`shell.rs` | 道具の許可の判断、シェルの現在地 |
| `http.rs` | 入口の検査、誰が呼んだか、断る答えの形 |
| `open.rs` | 画面を開く人の確かめ（リンクと、ブラウザの鍵） |
| `screens/` | 画面の口 |
| `pushes.rs` | エージェントのpushを受ける口 |
| `talks.rs` | 実行係を使う、ただ一つの口 |

## 口

このPCの中（`127.0.0.1`）だけで受ける。どの口も `Authorization: Bearer <鍵>` を付ける。

| 口 | 鍵 | すること |
|---|---|---|
| `POST /terminal/v1/links` | `sky/local.key` | 60秒の間に一度だけ使えるリンクを作る。`acz open` が呼ぶ |
| `POST /api/v1/browsers` | なし | リンクの符号（`code`）と名前（`name`）を渡し、ブラウザの鍵を受け取る |
| `POST /agent/v1/push/list`、`offer` | 会話の鍵 | `git-remote-acz` が呼ぶ |

次は、ブラウザの鍵が要る。変える口は、画面が作る操作ID（`operation`。ULID）を受け、変わった対象（`items`）と、送り直しだったか（`again`）を返す。返事がなければ、**同じ操作IDで送り直す**。一度しか行わない。

| 口 | 渡すもの | すること |
|---|---|---|
| `GET /api/v1/state` | | 版、プロバイダ、承認モード、pushを受けられるか、エージェントに渡していない環境変数の名前とわけ |
| `GET /api/v1/workspaces` | `archived` | 作業場所の一覧 |
| `POST /api/v1/workspaces` | `path`、`name` | 登録する。もうある場所なら、その行を返す |
| `GET /api/v1/threads` | | 会話の一覧。最後に入力のあった順 |
| `POST /api/v1/threads` | `workspace`、`provider`、`title`、`model`、`effort` | 会話を作る |
| `GET /api/v1/threads/{会話}` | | 会話の行と、CLIの様子（`link`） |
| `PATCH /api/v1/threads/{会話}` | `title`、`provider`、`model`、`effort` | 書いたものだけを変える。`model` と `effort` の `null` は、初めの値に戻す |
| `GET …/turns`、`…/events` | `before`、`after`、`limit` | 応答と、記録。何も書かなければ、終わりの方から100件 |
| `GET …/results/{記録}` | | 大きな結果の全文 |
| `POST …/inputs` | `text`、`now` | 入力する。`now` を付けると、今の応答に差し込む。できなければ次の応答で読む |
| `POST …/inputs/{入力}/withdraw` | | まだ送っていない入力を取り下げる |
| `POST …/stop` | | 応答をやめさせ、次を始めない |
| `POST …/release` | `reason`、`peer` | 止めている理由（会話の `holds`）を外す |
| `POST …/resolve` | `turn`、`input`、`resend` | 届いたか分からないものを、もう一度送るか、届いたものとする |
| `GET /api/v1/approvals`、`/{許可}` | `waiting`、`limit` | 許可と確認。新しい順 |
| `POST /api/v1/approvals/{許可}/answer` | `allow`、`text` | 許可に答える。一度だけ決まるので、`operation` は要らない。同じ答えの送り直しは受ける |

- **応答が終わったか**は、会話の `sent` が `null`、`waiting` が0、`link` が `null` か `idle` で分かる。`waiting` が残ったまま進まなければ、`holds`（止めている理由）、`unknown`（利用者が決めるもの）、`approvals`（答え待ち）を見る。
- 断る答えは `{"error": <記号>, "message": <わけ>, "rule": <決まりの番号>}`。記号は `contracts/COMMON-CONTRACT.md` の2章と同じ。鍵がないか使えなければ `unauthorized`。
- 画面の口を足すときは、`screens/` に置く。鍵の確かめと入口の検査が、まとめて掛かる。`tests/desk_screens.rs` の `routes` にも足す。

## 試験

`tests/common/live.rs` の `House` が、一時フォルダのデータと偽のCLIで、本物の実行ファイルを動かす。偽のCLIの台本は、作業フォルダに `fake-cli.jsonl` の名前で置く。
