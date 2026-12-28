# acz-server

サーバー。設計は `docs/DETAIL.md` 4章「サーバーの始まりと終わり」と11章。実行ファイルは `acz-server` で、中身は `src/desk/`と、入口の検査の `guard.rs`。始め方は、リポジトリの `README.md`。

| 場所 | 受け持つこと |
|---|---|
| `run.rs` | 始める順、始め直し、止める順 |
| `scene.rs`、`env.rs`、`keys.rs` | 会話の開き方、渡す環境変数、会話の鍵 |
| `rules.rs`、`first.rs` | 「守ること」の組み立てと、変わった部分。新しいデータに入れる、初めのProfileと共通の指示 |
| `gate.rs`、`shell.rs` | 道具の許可の判断、シェルの現在地 |
| `agents.rs` | 会話からの操作の入口。鍵、名乗り、送り直し、権限、保存の順 |
| `actors.rs` | 担当の登録。`wmh actor add` を呼ぶ口の約束と、答えが分かるまで呼び直す係 |
| `succeed.rs` | 担当を続ける、替える。止めて、CLIが終わるのを待ち、移す順と、続きの会話に添える文 |
| `letters.rs` | 会話の間のやり取りの口と、届いた依頼や返信を会話に渡す文 |
| `others.rs` | 会話から、ほかの会話を起動する、止める、様子を見る口 |
| `http.rs` | 入口の検査、誰が呼んだか、断る答えの形 |
| `open.rs` | 画面を開く人の確かめ（リンク、番号、ブラウザの鍵）、札 |
| `redact.rs` | 秘密を消す、端末の口。答えは `acz-cli` の `redact` が作る |
| `erasures.rs`、`erasures/run.rs` | 同じ文字列を、3製品で探し、順に消す |
| `data.rs` | 控えと書き出しの、端末の口。答えは `acz-cli` の `backup` が作る |
| `daily.rs` | 日ごとの控えと掃除。その日の最初のTurnの前にすることは、ここ |
| `changes.rs` | 変わったことの知らせ（WebSocket） |
| `screens/` | 画面の口 |
| `works.rs` | 長くかかる仕事の様子（凍結、解除、確かめ） |
| `pushes.rs` | エージェントのpushを受ける口 |
| `talks.rs` | 実行係を使う、ただ一つの口 |
| `web.rs` | 画面のファイルを返す |

## 口

このPCの中（`127.0.0.1`）だけで受ける。`acz.toml` に `[remote]` を書くと、Tailscale Serveから転送されたものを受ける口も開く。そこには画面の口だけを出し、許したログイン名も確かめる。どの口も `Authorization: Bearer <鍵>` を付ける。画面のファイルだけは、鍵なしで返す。

| 口 | 鍵 | すること |
|---|---|---|
| `POST /terminal/v1/links` | `sky/local.key`（準備の状態では、設定のフォルダの `setup.key`） | 60秒の間に一度だけ使えるリンクを作る。`acz open` が呼ぶ |
| `POST /terminal/v1/redact` | `sky/local.key` | 秘密を消す。`acz redact` が呼ぶ。終わるまで返らない。本文に消す文字列が入るので、読めない本文のわけを返さない |
| `POST /terminal/v1/data` | `sky/local.key` | 控えを作る、確かめる、書き出す。`acz backup` と `acz export` が、サーバーが鍵を持っているときに呼ぶ。終わるまで返らないが、写す間も会話は続けられる |
| `/terminal/v1/setup` とその下（`data`、`products…`、`providers`、`profiles…`、`state`、`workspaces`） | `sky/local.key`（準備の状態では `setup.key` で、`setup` と `setup/data` だけ） | `acz setup` が呼ぶ。渡すものと答えは、画面の口の `/api/v1/setup`、`/api/v1/setup/data`、`/api/v1/products…` などと同じ |
| `POST /api/v1/browsers` | なし | リンクの符号か8桁の番号（`code`）と名前（`name`）を渡し、ブラウザの鍵を受け取る。違う、切れた、使われた番号は、同じ文で断る |
| `POST /agent/v1/push/list`、`offer` | 会話の鍵 | `git-remote-acz` が呼ぶ |

次は、ブラウザの鍵が要る。変える口は、画面が作る操作ID（`operation`。ULID）を受け、変わった対象（`items`）と、送り直しだったか（`again`）を返す。返事がなければ、**同じ操作IDで送り直す**。一度しか行わない。

| 口 | 渡すもの | すること |
|---|---|---|
| `GET /api/v1/state` | | 版、DBの世代（`generation`）、消した回数（`erased`。`words` は利用者が文字列を消した回数、`places` は会話を消したときと、WMHとKBPで消されて写しを消したときも足す回数）、つないでいる製品（`connected`）、プロバイダ、始めたときの様子、設定、pushを受けられるか、エージェントに渡していない環境変数の名前とわけ |
| `PATCH /api/v1/settings` | `approval_mode`、`auto_resume`、`pass_names`、`seen` | 設定のうち、書いたものだけを変える。`approval_mode` と `pass_names` を変えるときは、見ていた値を `seen` の同じ名前に必ず付け、今の値と違えば `conflict`。`pass_names` は、続いている会話にも、次の応答から効く |
| `POST /api/v1/tickets` | | 変化の知らせにつなぐ札を受け取る。20秒の間に、一度だけ使える |
| `GET /api/v1/browsers` | | 覚えたブラウザの一覧（`me` は呼んだブラウザ）と、呼んだブラウザが出した番号の様子（`number`。`waiting`、`used`（`name`）、`burned`、`expired`。なければ `null`） |
| `POST /api/v1/browser-numbers` | | 別の端末を足す番号（`number`）を出す。`seconds` の間に一度だけ使える。`url` は新しい端末で開く場所。前の番号は使えなくなる。Tailscaleの口がなければ `blocked` |
| `POST /api/v1/browsers/{id}/remove` | `operation` | 一覧から外す。接続を切り、札と、出した番号も使えなくする |
| `GET /api/v1/backups` | | 控えの様子。最後に作れた時刻（`last`）、今日の分が作れていないわけ（`failed`。`no_space`、`cannot_read`、`cannot_write`、`damaged`、`busy`、`internal`）、使えない控えの数（`unusable`）、壊れて移したDBの数（`broken`）、つないだ製品ごとの分（`products`。`product`、組に入っている最後の控えの時刻の `last`、今日の組に欠けているわけの `failed`。`unavailable`、`product_mismatch`、`unknown`、`no_data`、`busy`、`refused`、`no_actor`、`unreadable`、取る前に止まったなら `stopped`） |
| `POST /api/v1/backups` | | 今すぐ取る。WMHとKBPの分も取り終えてから、同じ形を返す（1つに最長5分）。送り直しても、控えは一つで、欠けた製品の分だけを取り直す |
| `GET /api/v1/quota` | | プロバイダごとの利用枠（`providers` の `windows`）。枠の名前（`label`）、長さ（`window_mins`。分）、使った割合（`used_percent`）、戻る時刻（`resets_at`）、状態（`status`。`ok`、`warning`、`exhausted`、`unknown`）、知らされた時刻（`seen_at`）。知らされていない値は `null`。プロバイダへは読みに行かず、覚えている値を返すので、サーバーを起動し直すと空になる |
| `GET /api/v1/requests` | | 終わっていない依頼と質問（`letters`。`kind`、送った側と受けた側の今の会話の `sender`、`receiver`、次に動くべき会話の `holder`、`task_ref`、`task_version`、本文の初め400文字の `body`、`created_at`、`accepted_at`、今の番の `reminded_at`、`silent_at`）と、待ちの輪（`cycles`。輪を作る依頼と質問のIDの並び）。ACZのDBだけから出す |
| `GET /api/v1/requests/stuck` | | ACZの会話が始めて、担当の会話が自分からは動き出さないのに、WMHで実行中の試行。`state`、`why`、`position`、`runs`（`ref`、`rev`、`title`、`task`、`started_at`、`executor`、担当が今いる会話の `thread`、始めた会話の `from`）、一覧に続きがあれば `more`。「不明」にするのは、`decisions` の `run.settle` |
| `GET /api/v1/usage` | | 使用量の合計。会話ごと（`threads`。消した会話は入らない）、プロバイダごと（`providers`）、PCの暦の日ごと（`days`）。応答の数（`responses`）、入力か出力の数が分からない応答の数（`unknown`）、`input_tokens`、`cached_tokens`、`output_tokens`。合計には分かる分だけが入り、一つも分からなければ `null` |
| `GET /api/v1/notices` | `unread`、`limit` | 利用者への知らせ。新しい順 |
| `POST /api/v1/notices/read` | `notices`（番号の並び） | 読んだことにする。何度行っても同じなので、`operation` は要らない |
| `GET /api/v1/workspaces` | `archived` | 作業場所の一覧 |
| `POST /api/v1/workspaces` | `path`、`name` | 登録する。もうある場所なら、その行を返す。ネットワークの場所は、開かずに断る |
| `GET /api/v1/workspaces/look` | `path` | 登録の前に、登録と同じ見方で調べる。何も書かない。本当の場所（`path`）、付ける名前（`name`）、Gitか（`git`）、最初のコミット（`roots`）、もう登録して使っている作業場所（`workspace`）、登録すると当たり得るリポジトリの今の設定（`repositories`。`GET /api/v1/repositories` と同じ形）。登録で断る場所は、同じ文で断る |
| `POST /api/v1/workspaces/{作業場所}/worktrees` | `name` | この作業場所のリポジトリから、worktreeと新しいブランチを作って登録する（10章）。`path`、`branch`、`warnings` も返す。利用者には今のプロバイダがないので、送らない場所では断らず、規則を新しい場所へ引き継ぐ |
| `POST /api/v1/workspaces/{作業場所}/archive` | | 片付ける。一覧と、新しい会話の選び先から外すだけで、フォルダとブランチは消さない。使っている会話は、そのまま続く。同じ場所を登録し直すと戻る |
| `GET /api/v1/workspaces/{作業場所}/diff` | | 今のコミットと作業フォルダの違い（`files`）。`path`（作業ツリーの根から）、`code`（`git status --porcelain` の2文字）、`patch`、`binary`（バイナリか、4 MBを超える）、`cut`（差分が途中まで。1件64 KB、全部で1 MB）。Gitの知らないファイルは、大きさ（`size`）まで。一覧は1,000件までで、超えれば全体の `cut`。Gitの中にないか、読めなければ `blocked` |
| `GET /api/v1/conflicts` | | 同じリポジトリの別々のworktreeで、保存していない変更が重なるファイル（`conflicts` の `path` と `threads`）。保管していない会話の作業場所を読む。読めなかった作業場所は `unread` |
| `GET /api/v1/setup` | | 初めの設定の様子。データがあれば `ready`（`true`）と `path`。準備の状態では `ready` は `false` で、`path` のほかに、`from`（`argument`、`environment`、`cosmos_file`、`os`）と `fixed`（画面で変えられない） |
| `GET /api/v1/folders` | `path` | 作業場所を選ぶためのフォルダの一覧（`folders` の `name`、`path`、`link`、`choosable`、`why`）。ファイルは出さない。`path` を書かなければ、ホームとドライブ。`why` は `products`（3製品のデータと設定の場所）、`network`（開かない）、`unreadable`、`name`（点か空白で終わる名前）。1,000件を超えれば `cut`。見ている場所そのものの `path`、`parent`、`choosable`、`why` も返す |
| `GET /api/v1/threads` | | 会話の一覧。最後に入力のあった順。`answered_at` は、送った応答が最後に終わった時刻。`continued_by` は、担当を続けるか替えた先の会話 |
| `POST /api/v1/threads` | `workspace`、`profile`、`provider`、`title`、`model`、`effort`、`actor`、`actor_name` | 会話を作る。`actor` は下の「担当」。`profile` を書かなければ、使えるもののうち、いちばん古いもの。`provider` を書かなければ、Profileの値。作った後は、Profileを直しても、プロバイダは替わらない |
| `GET /api/v1/threads/{会話}` | | 会話の行と、CLIの様子（`link`） |
| `PATCH /api/v1/threads/{会話}` | `title`、`rev`、`generation`、`provider`、`model`、`effort` | 書いたものだけを変える。`title` には、見ていた会話の `rev` と、`state` の `generation` が要る。どちらかが今と違えば `conflict`（秘密を消すと `rev` が上がり、控えから戻すと世代が替わるので、消した文を書き戻さない）。`model` と `effort` は、この会話だけの値。`null` は、Profileの値（なければ、プロバイダの初めの値）に戻す |
| `GET …/value` | | 会話を送ってよいプロバイダ。利用者が決めた値（`own`）、読んだものの値も合わせたもの（`whole`）、読んだものだけの値（`others`） |
| `PUT …/value` | `ai`（`{"all":"allow","except":{"codex":"deny"}}` の形）、`seen`（見ていた `own`。必ず付ける） | 会話の値を決める。今の `own` が `seen` と違えば `conflict`。厳しくした分は、渡した先の会話にも伝わる。緩めても、`whole` は、読んだものの値より緩くならず、もう渡した先も緩まない |
| `POST …/actor` | `actor`、`actor_name` | 担当なしの会話に、後から付ける。登録を断られた会話で、選び直すときにも使う |
| `POST …/continue`、`…/replace` | `accept`、`title`、`workspace`、`profile`、`provider`、`model`、`effort`。`replace` には `actor`、`actor_name` も | 会話を止め、同じ担当か、別の担当で、新しい会話が続ける。CLIの終わりを待つので、25秒ほど返らないことがある |
| `GET /api/v1/actors` | `profile` | 今は使われていない担当（`actors`。最後に使ったものが先）と、新しい担当の初めの名前（`name`） |
| `GET …/turns`、`…/events` | `before`、`after`、`limit` | 応答と、記録。何も書かなければ、終わりの方から100件。待ちの応答の `line` は、何番目に送るか（1から）。送り直したものが先になるので、番号の順とは違うことがある |
| `GET …/results/{記録}` | | 大きな結果の全文 |
| `GET …/turns/{番号}` | `after`（記録の `seq`） | 応答一つ（`turn`）と、その記録（`events`。書いた順に500件まで。まだ後があれば `more`） |
| `GET …/turns/{番号}/given` | | 応答一つの中身。渡した順の `items`（`how` は `given`、`omitted`、`opened`。`section`、`ref`、`title`、`range`、`bytes`、`count`、`reason`、`text`）、変わったファイル（`files`。作業場所の外は `..`）、使った量（`usage`。知らされていない項目は `null`） |
| `POST …/inputs` | `text`、`now`、`attachment_ids` | 入力する。`now` を付けると、今の応答に差し込む。できなければ次の応答で読む。`attachment_ids` は、この会話に上げた添付の番号（8個まで）。あれば `text` は空でもよく、`now` を付けても差し込まずに次の応答で読む |
| `POST …/attachments` | `?operation`、`name`。本文はファイルの中身そのもの | 開いている会話に添付を置き、番号（`id`）、保存した名前（`name`）、中身から決めた形（`media_type`）、大きさ（`bytes`）、送り直しか（`again`）を返す。20 MiBまで。受ける形は `docs/DETAIL.md` の「添付」。大きく超える本文は、読み切る前に断るので、答えが届かず接続が切れることがある。画面は、送る前に大きさを確かめる |
| `GET /api/v1/attachments/{番号}` | | 添付の中身。画像の4種だけをその形で、ほかは保存させる形で返す |
| `POST …/inputs/{入力}/withdraw` | | まだ送っていない入力を取り下げる |
| `POST …/inputs/{入力}/withhold` | | 送ってよいか確かめられない依頼か返信（`holds` が `confirm_send`）を、届けないと決める。確認待ちも外れ、送り手には、断りか、届けられなかったことだけが届く |
| `GET …/switch` | `provider`、`allow`（応答の番号を `,` で区切る）、`remembered` | プロバイダを替えられるかを確かめる。会話の中身の元を、WMHとKBPで開き直してから答えるので、10秒までかかる。送れない応答（`blocked`、`first_blocked`）と、その元（`sources`。番号と題。題がなければ参照。届いたものには種類の `kind`、渡したものでなくエージェントが開いたものには `opened`）、そのうち見ても渡せないもの（`unverified`）、「ここまで」の番号（`until`）と抜く範囲（`leave_out`）、その間に変わったファイル（`files`、`outside`）、会話の値そのものが送れないか（`thread_denied`）、確かめの印（`check`）を返す。`unconfirmed` は、今の値を確かめ直せず、最後に確かめた値を使ったもの。製品（`product`）ごとの件数（`count`）と、いちばん古い確かめの時刻（`oldest`。覚えていなければ `null`）。`remembered=true` なら、製品を呼ばず、覚えている値で答える（10秒は待たない。`unconfirmed` は空）。このときだけ `remembered` に、元の数（`count`）と、いちばん古い確かめの時刻（`oldest`）を返す。画面は、会話を開くたびの表示にこれを使う |
| `POST …/switch` | `provider`、`check`、`answer`（`go`、`cut`、`stay`）、`allow`（番号の並び） | 替える。もう一度開き直し、見せたものと違えば `conflict`。`cut` は、送れるところまでで続ける |
| `POST …/stop` | | 応答をやめさせ、次を始めない |
| `POST …/close` | | 使っていないCLIを閉じる。裏の処理と予約は失われる（`link.kept`） |
| `POST …/release` | `reason`、`peer` | 止めている理由（会話の `holds`）を外す |
| `POST …/resolve` | `turn`、`input`、`resend` | 届いたか分からないものを、もう一度送るか、届いたものとする |
| `POST …/carry` | `inputs`（入力の番号の並び） | 担当を移した後、前の会話に残る利用者の入力を、続きの今の会話へ送る。取り下げと追加は一度に行い、添付も指す。前の会話の「送ってよい先」が、続きの会話より厳しければ `blocked`。残っていない番号があれば `conflict`。利用者だけの操作 |
| `GET …/archive` | | 保管する前に知らせるもの。応答中か（`answering`）、終わりになる依頼と質問（`letters`。`id`、`kind`、この会話が出したものかの `mine`、相手の会話の `peer`）、未記録の決定の数（`unrecorded`）、まだ送っていない入力（`inputs`）、担当（`actor`。WMHにつないでいるときだけ）、担当を「活動の終わり」にするかを尋ねてよいか（`retire`） |
| `POST …/archive` | `letters`（番号の並び）、`inputs`、`unrecorded`、`retire` | 保管する。`retire` を真にすると、担当を「活動の終わり」にする操作も、同じ保存で残し、裏で送る（`GET /api/v1/decisions` に `actor.retire` として出る）。断られても保管は済んだままで、知らせ（`decision_not_made`）を出す。渡すのは、見る口が返したもの。見た後に増えていれば `conflict`。応答中は `blocked`。依頼と質問の取り下げや知らせ、入力の取り下げは、同じ保存で行う。開いているCLIは閉じる。戻す操作はない |
| `GET …/erase` | | 会話を消す前に見るもの。消す口に渡す `seen`、応答中か（`answering`）、終わりになる依頼と質問（`letters`。`archive` と同じ形）、まだ送っていない入力の数（`inputs`）、未記録の決定の数（`unrecorded`）、失われる裏の処理（`background`）、相手の会話に残る依頼と返信（`sent`）、写しか続きの残る会話（`heirs`。`kind` は `fork` か `continued`）、WMHとKBPに書いたもの（`wrote`。`…/wrote` の `products` と同じ形）、結果の分からない操作（`unsettled`）、期限まで残る控え（`backups`） |
| `POST …/erase` | `seen`、`accept`（`wmh_unread`、`kbp_unread`、`unsettled` の並び） | 会話を消す。戻せない。会話を止め、CLIが終わるのを待つので、25秒ほど返らないことがある。見た後に増えていれば `conflict`。応答中は `blocked`。調べられない製品か、結果の分からない操作があれば `blocked` で断り、`needs` に承知の要るもの、`detail` にわけを入れる。調べないまま消したら、知らせ（`erased_unchecked`。`thread`、`unread`）に残す。一時ファイルが使用中で残れば、知らせ（`erased_files_left`。`thread`）を出し、後でまた消す |
| `GET …/rewind` | `to`（応答の番号） | 巻き戻す前に見るもの。何も変えない。行う口に渡す `seen`、もう一度届くもの（`again`。元の順）、取り下げる待ちの入力（`withdrawn`）と、相手がまだ読んでいないもの（`called_off`）、取り下げる許可と問いの数（`approvals`）、取り消す応答で頼んだことへの返事のうち待ちに残る数（`replies_waiting`）、現在地の版と項目の数の今（`note`）と後（`note_after`）、答え待ちの数（`awaited`）、止まる裏の処理（`background`）、戻らないもの（`kept`。変わったファイル `files`、つないでいる製品 `products`、送ったpush `pushes`、起動した会話 `started`、ほかの会話が受け取ったもの `received`）。応答中や不明があれば `blocked`。`again`、`withdrawn`、`called_off` の各項目は `id`、`kind`、相手の会話の `peer`。`again` と `withdrawn` は、本文があれば、初めの200文字を `text` に持つ |
| `POST …/rewind` | `to`、`seen` | 指定した応答より後を取り消す。会話を止め、CLIが終わるのを待ってから、一度に保存する。25秒ほど返らないことがある。間に合わなければ `unavailable`（会話は止まったまま。同じ操作IDで続きから行う）。見た後に変わっていれば `conflict` |
| `GET …/fork` | `at` | 分岐する前に見るもの。何も変えない。分岐点（`at`）、写す応答の数（`turns`）、作業場所（`workspace`）、写さないものの数（`left`）、つないでいる製品（`products`）。行えないときは、行うときと同じわけで `blocked`。行う口は、見た後に変わっていても断らず、行った時の数を返す |
| `POST …/fork` | `at`（応答の番号。省くと最後の応答）、`actor`（`new`、`none`。省くと、WMHにつないでいれば `new`）、`actor_name` | 指定した応答までを写した、新しい会話を作る。元の会話は何も変えない。返すのは、新しい会話（`thread`）、元と同じ作業場所（`workspace`。作業フォルダは分かれない）、写さなかったものの元の会話の数（`left`：待ちの入力のあるTurn `waiting`、まだ返していない依頼と質問 `to_answer`、返事を待つもの `awaiting`、答え待ちの問いと許可 `approvals`、許し `clearances`、この会話だけのpushの許し `grants`、担当 `actor`、WMHとKBPの答え待ち `awaited`）、つないでいる製品（`products`）。応答中、届いたか分からないTurnがあるとき、そのTurnから分岐できないときは `blocked` |
| `GET /api/v1/resume` | | 受領の後に中断して、ほかに止めている理由のない会話（`threads` の `thread`、`turn`、中断したわけの `why`、時刻の `at`）。利用者が止めたもの、利用上限、届いたか分からないもの、別の会話が続きをしているものは入らない |
| `POST /api/v1/resume` | `threads`（会話の番号の並び。500件まで） | 渡した会話のうち、今も上の対象のものだけに、続きの入力を一度の保存で入れる。会話ごとに、再開したか（`resumed`）を返す。変わった対象の `items` は返さない |
| `GET …/note` | `version` | 現在地。欄ごとの項目（`items`）、見ていたものとして渡す `seen`、大きさ（`bytes`）と上限（`limit`）、未記録の決定の数（`unrecorded`）、版の並び（`versions`）。`version` を書くと、前の版 |
| `PUT …/note` | `seen`、`items`（下の欄の並び） | 全体を置き換える。前からある項目は、`id` を付けると、その番号のまま残る |
| `POST …/note/items` | `seen`、`kind`、`text`、`about` | 1件足す |
| `PATCH …/note/items/{項目}` | `seen`、`text`、`about` | 書いたものだけを直す。`about` の `null` は、添えたものを外す |
| `POST …/note/items/{項目}/done` | `seen` | 終わったので外す |
| `GET /api/v1/profiles` | `archived` | Profileの一覧と、今の中身。作った順 |
| `GET /api/v1/profiles/{Profile}` | `version` | 中身と、版の並び（`versions`）。`version` を書くと、前の版 |
| `POST /api/v1/profiles` | 下の欄 | 作る。`name` のほかは省ける |
| `PATCH /api/v1/profiles/{Profile}` | `rev`、`generation`、下の欄 | 書いたものだけを直す。`rev` は見ていた更新番号、`generation` は `state` のDBの世代。違えば `conflict` |
| `POST …/archive` | | 片付ける。新しい会話で選べなくなる。使っている会話は、そのまま続く |
| `GET /api/v1/instructions` | | 共通の指示。先頭が全体、続きが作業場所ごと。`unwritten` は、まだ書いていない所を書くときの `seen` |
| `PUT /api/v1/instructions` | `workspace`、`seen`、`generation`、`text` | 共通の指示を置き換える。`workspace` を書かなければ、全体。`seen` は、見ていたもの。`generation` は、DBの世代 |
| `GET /api/v1/rules` | `profile`、`workspace`、`provider` | 会話を開くときに渡す「守ること」。部分ごとの文と分量（`bytes`）、上限（`limit`）。会話ごとに違う一時フォルダの場所は `<会話ごとの場所>` と出すので、渡すものとは分量が少し違う |
| `GET /api/v1/path-rules` | | 送らない場所（`rules` の `path`、`ai`、`added_at`） |
| `GET /api/v1/path-rules/near` | `path` | 場所の周り。登録する形の場所（`path`。初めての場所は、リンクを解く）、今の規則（`rule`）、上に重なる規則（`above`）、作業フォルダがその中にある会話（`inside`）と、作業フォルダが場所を含む会話（`around`）。ない場所と相対の場所は断る。ネットワークの場所は、開かずに断る（`PUT` も同じ） |
| `PUT /api/v1/path-rules` | `path`、`ai`（送らないプロバイダが1つは要る）、`seen`（見ていた `ai`。まだない場所は `null`。省けない） | 足すか直す。今の値が `seen` と違えば `conflict` |
| `POST /api/v1/path-rules/remove` | `path`、`seen` | 外す。今の値が `seen` と違えば `conflict` |
| `GET /api/v1/tool-classes` | | MCPの道具（`tools` の `tool`、`server`、`name`、`class`）。分類したものと、許可を尋ねたことのあるもの。`class` は `read`、`external` か `null` |
| `PUT /api/v1/tool-classes` | `tool`、`class`（`read` か `external`）、`seen`（見ていた `class`。なければ `null`。省けない） | 分類を決める。今の分類が `seen` と違えば `conflict`。分類を消す口はない |
| `GET /api/v1/approvals`、`/{許可}` | `waiting`、`limit` | 許可と確認。新しい順 |
| `POST /api/v1/approvals/{許可}/answer` | `allow`、`text` | 許可に答える。一度だけ決まるので、`operation` は要らない。同じ答えの送り直しは受ける。pushの確認と問いには使えない |
| `POST …/reply` | `text` | エージェントの問い（種類 `ask`）に答える。次の入力で届く。`operation` は要らず、同じ答えの送り直しは受ける |
| `POST …/dismiss` | | 問いを、答えずに閉じる。何も届けない |
| `POST /api/v1/approvals/{許可}/push/allow` | `hours`、`every_thread` | pushを許す。`hours`（1、4、8）を書くと、続くpushもまとめて許す。送るのは裏で、結果は `push.send_state` に出る。`operation` は要らず、同じ許し方の送り直しは受ける |
| `POST …/push/deny` | `text` | pushを断る。`operation` は要らない |
| `POST …/push/seen` | `findings`（並びの番号。0から） | 見つけたものに、確かめた印を付ける。外すことはない |
| `GET …/push/diff` | | 許す前に見る差分。調べた番号から表示のたびに作り、見つけたもののある行、名前、コミットの文を伏せる。返すのは、`total`（送るコミットの数）、`commits`（`id`、`message`、`files`）、`tags`、`more_files`、`partial`。`message` と `tags` の一つは、行（`lines`）と、上限で出さなかった行の数（`omitted`）。行は `mark`（`+`、`-`、空白、`@`）、`text`、`hidden`。二進、大きいもの、会話の記録などは、行の代わりに `note`。どこにも保存しない。答えを待っていない確認には返さない |
| `POST …/push/check` | | `send_state` が `unknown` のpushを、もう一度確かめる。送らない。仕事を返す |
| `GET /api/v1/push-grants` | `ended`、`limit` | 効いているまとめての許しと、それで送ったもの。`ended` なら、終わったものも |
| `POST /api/v1/push-grants/{許し}/renew` | `hours`、`every_thread` | 時間を選び直すか、どの会話にも広げる。新しい許しに替わる |
| `POST …/revoke` | | 取り消す。`operation` は要らない |
| `GET /api/v1/repositories` | | リポジトリの公開の区分、pushの方針、凍結した時刻。作業場所の `repository` と結び付く |
| `PATCH /api/v1/repositories/{リポジトリ}` | `audience`、`push_policy`、`push_refs`、`generation`、`seen` | 書いたものだけを変える。`push_refs` は、方針が `listed` のときに要る。`seen` は見ていた `audience`、`push_policy`、`push_refs`（決めていないものは書かない）で、必ず付ける。今と違うか、DBの世代が違えば `conflict` |
| `POST …/look`、`…/check` | | 凍結の前の調べ、付いているかの確かめ。何も変えないので、`operation` は要らない。仕事を返す |
| `POST …/freeze`、`…/thaw` | | 凍結、解除。始めたら返す。`again` と `work`（仕事）が付く |
| `GET /api/v1/products` | | WMHとKBPの様子。`linked`（つないだ）、`usable`（使える）、`program`（場所）、`state`（`fits`、`other`（版が合わない）、`unknown`（見つからないか、確かめられない））、`version`、`why`、`data`（`ready`、`missing`（`init` が要る）、`unknown`）。結んだ担当（`user_actor`、`automation_actor`）と、KBPだけのときの利用者の名前（`kbp_user`）も返す |
| `POST /api/v1/products/{製品}/init` | `user_name`（WMHと、WMHを使わないKBP）か、`user_actor`（WMHの人を管理者にするKBP） | データがなければ作る。`admin`（作った最初の管理者。前からあれば `null`）を返す。`user_actor` のときは、WMHに「KBPの自動処理」の担当がなければ作って渡す |
| `GET /api/v1/products/wmh/people` | | 利用者として結べる、WMHの活動中の人 |
| `POST /api/v1/products/{製品}/link` | `user_actor`（WMHだけ。必ず要る）、`user_name`（KBPだけ） | つなぐ。`製品` は `wmh` か `kbp`。ACZの自動処理の担当がなければ作る。WMHの担当を結んでいなければ、KBPは利用者の名前が要り（`needs` は `user_name`）、WMHの担当で作られたKBPは、先にWMHをつなぐ（`needs` は `wmh`）。覚えた名前があって担当を結んだ後は、`kbp actor link` でつないで、名前を忘れる。版が合わなければ `unsupported`、データがまだない、返事がないときは `unavailable`、相手が断ったら `blocked`（`detail.code` に相手の記号） |
| `POST /api/v1/products/{製品}/unlink` | | 外す。結んだ担当は残る |
| `GET /api/v1/providers` | | Claude、Codex、agyの様子（`providers` の `name`、`found`、`version`、`login`（`done`、`missing`、`unknown`）、`why`）。AIは呼ばない。返るまでに最長20秒ほど |
| `GET /api/v1/inbox` | `product` | 「あなたの番」のうち、WMHとKBPの分（`products`。書かなければ両方）。`product`、`state`、`why`、`position`、`items`（製品の `inbox` の形のまま）、`last`（取得できないとき、最後に読めた `items` と時刻の `at`。なければ `null`）、`sending`（まだ結果の分からない判断。下の `decisions` の行）。製品ごとに呼べば、遅い方を待たない |
| `GET /api/v1/outside` | `ref`、`record` | WMHかKBPの対象を、利用者として開く。`state`、`why`、`position`、`item`（製品の `show` か `proposal show` の形のまま。なければ `null`）。`record`（「あなたの番」の代理の記録の番号）を書くと、`item` の代わりに `record`（記録した人の `by`、`decided_by`、`source`、`at`、`reason`）。`source` は、発端を一つに決められなければ `null` |
| `GET /api/v1/outside/said` | `source`（`acz:thread/<ID>#turn=<番号>`） | 代理の記録の、元の発言。`state`、書いたままの `words`（`text`、問いへの答えなら `question`、`at`）、分岐して写した応答なら元の応答（`from`） |
| `GET …/wrote` | `from`（応答の番号） | この会話を発端や根拠にした、WMHとKBPの記録（`products`）。`product`、`state`、`why`、対象の数の `count`、結び方ごとの `items`（製品の `links` の形のまま。KBPの `excerpt_bytes` が0より大きければ、写した抜粋がKBPに残る）。`from` を書くと、その番号から後の応答の分だけ。巻き戻す前に見せる |
| `GET /api/v1/outside/list` | `kind`、`state`（`,` で区切る）、`goal`、`depth`、`project`、`assignee`、`limit`（200まで。初めは50）、`after` | WMHの一覧（目標、問い、作業、実行など）。`state`、`why`、`position`、`page`（`items`、続きがあれば `limited` と `next`）。`next` を `after` に渡して続ける |
| `GET /api/v1/outside/grants` | `target`、`to` | 任せた権利（`grants`。WMHの `grant list` の形のまま）。全部を読み切ってから返し、読み切れなければ `unavailable` |
| `GET /api/v1/outside/names` | `ref`（`,` で区切る。200件まで） | WMHの参照の題と状態。`items` の `ref`、`status`（`ok` か、ない・失われた）、`title`、`state`。`wmh resolve` を50件ずつ呼び、一つでも読めなければ全部を `unavailable` にする |
| `POST /api/v1/decisions/try` | `what`（`visibility` か `grant.give`）、`ref`、`expect`、`input` | 送る前に、何が変わり、何が緩むかを見る。何も保存しない。`changes` に、`items`（`ref`、`title`、今の `ai`・`external`、新しく送れるようになる `opens`）、`loosens`、`hidden`（参照を示せないものの数。`linked` を真にして1以上なら、緩むとみなす）、`seen`（緩める判断に、そのまま渡すもの）、`given`（同じ相手に、もう任せてあるもの）、`refused`（送っても断られるなら、記号とわけ） |
| `POST /api/v1/decisions` | `what`、`ref`、`expect`、`position`、`input` | 判断を送る。結果を10秒まで待ち、下の行を返す。まだ分からなければ `state` は `pending` で、裏で送り直す。同じ対象に `pending` のものがあれば `blocked` で断り、`detail.pending` にその行を入れる |
| `POST /api/v1/decisions/{判断}/resend` | `expect`、`position` | 相手が控えから戻って `missing` になった判断を、同じ操作IDと同じ中身で送り直す。`expect` は、今の様子を見せた後の `rev`。下したときと違えば `conflict` で断るので、新しい判断として決め直してもらう。更新番号を渡さない判断では、書かない。返事は `POST /api/v1/decisions` と同じ |
| `POST /api/v1/decisions/{判断}/drop` | | `missing` の判断を、もう送らないと決める（`abandoned`） |
| `POST /api/v1/erasures/look` | `word`（消す文字列。操作IDは要らない）、`of`（続ける消去。書くと、製品ごとの `before` に、これまでの様子と初めの件数が付く） | 同じ文字列を、WMH、KBP、ACZで探す。何も変えず、何も残さない。次に渡す番号（`seen`）、製品ごとの分（`products`。消す順）、`whole`、`needs_count`、`needs`、`guards`（消すと変わる守り）、`attachments`（文章ではない添付。`found` なら、入っている。`name` は保存した名前で、消す文字列は伏せる。`thread` は置いた会話）。下の「秘密を消す」 |
| `POST /api/v1/erasures` | `word`、`seen`、`reason`（240文字までの1行）、`accept`、`attachments`（消す添付の番号） | WMH、KBP、ACZの順に消し始める。終わりは待たない。返すのは、下の「消去」。見た時と違う文字列なら `conflict`。`needs` にあるもの（`accept_unreachable`、`wmh_unread`、`kbp_unread`）は、承知したら `accept` に入れる。送り直しは、今の様子を返す |
| `POST /api/v1/erasures/{操作}/resume` | `word`、`seen`（`of` を付けて見たもの）、`accept`、`attachments` | 終わっていない製品だけを続ける |
| `POST /api/v1/erasures/{操作}/close` | | 終わらない消去を閉じる。済んだと言えない製品の `result` に `closed`（真）を足すだけで、`state` は変えない。閉じた分は、起動時の `erasure_unfinished` に出ない。一覧には残る。消している間は `blocked`。何度行っても同じ |
| `GET /api/v1/erasures` | | 消去の一覧（`erasures`）。新しい順 |
| `GET /api/v1/decisions` | `open`、`limit` | 送った判断（`decisions`）。新しい順。`open` なら、終わっていないものだけ |
| `GET /api/v1/works` | | 長くかかる仕事の様子と結果。新しい順 |
| `GET /api/v1/allowed-addresses` | | pushの検査の作者欄で、許したメールアドレス |
| `POST /api/v1/allowed-addresses` | `address` | 足す。小文字にして置き、置いた形を `added` に返す |
| `POST /api/v1/allowed-addresses/remove` | `address` | 消す |
| `GET /api/v1/push-hosts` | | pushの確認の前に、今の番号を尋ねてよいホスト |
| `POST /api/v1/push-hosts` | `host` | 足す。`example.test:8443` のような名前とポートか、`https://`、`ssh://` で始まる送り先。比べる形にそろえて置き、`added` に返す |
| `POST /api/v1/push-hosts/remove` | `host` | 消す。一覧に出た形で渡す |
| `GET /api/v1/scan-words` | | pushの検査で探す語。伏せ字（`word`）、番号、種類（`personal`、`video`）、足した時刻。足せる数の上限（`most`）も返す |
| `POST /api/v1/scan-words` | `words`（`kind` と `word` の並び） | まとめて足す。一つでも足せなければ、何も足さない。`items` は、渡した順 |
| `POST /api/v1/scan-words/{語}/remove` | | 番号で消す |

- **応答が終わったか**は、会話の `sent` が `null`、`waiting` が0、`link` が `null` か `idle` で分かる。`waiting` が残ったまま進まなければ、`holds`（止めている理由）、`unknown`（利用者が決めるもの）、`approvals`（答え待ち）を見る。
- 断る答えは `{"error": <記号>, "message": <わけ>, "rule": <決まりの番号>}`。記号は `contracts/COMMON-CONTRACT.md` の2章と同じ。鍵がないか使えなければ `unauthorized`。
- **pushを許せないとき**は `blocked` で断り、`needs` に、先に要るものを並べる。`audience`（公開の区分を決める）、`findings`（見つけたものの全部に印を付ける）、`scan`（調べ終わるのを待つ）、`once`（まとめては許せない。1回だけなら許せる）。
- pushの許可、断り、凍結、解除などは、前に落ちたときの片付けが済むまで待たせ、サーバーを止める準備を始めたら `unavailable` で断る。
- **名前だけで足したホストは、二つになることがある。** 比べる形が、`https` と `ssh` で違うため。例えば `Work` は、`Work`（`ssh` の別名）と `work`（`https`）になる。消すのは一つずつ。
- **探す語は、どの返事にも出ない。** 断るわけには、何番目かだけを書く。伏せ字はどの語でも同じなので、どの番号か分からなければ、同じ語をもう一度足すと、もうある行の番号が返る（`created` が偽）。
- **現在地**の `kind` は、`goal`（目的。1件だけ）、`decided`（決まったこと）、`open`（未決）、`next`（次の一手）、`avoid`（触れてはいけないこと）、`see`（参照先）。`about` は、`decided` では記録先（なければ未記録）、`open` では待っているもの、`see` では開くとき。ほかの欄には書けない。中身が変わったときだけ、版が増える。
- **現在地を断るとき**は `detail` に、直す所を入れる。秘密らしい文字列なら `places`（`id` か `nth`（渡した並びの何番目か。0から）、`about` の中か、`line`）。上限を超えたら `shrink`（縮められる項目と `bytes`。大きい順）。文は、どの返事にも出さない。
- 応答の `added` は、ACZが入力に添えて渡した文。利用者が書いたものは `inputs` だけにある。`inputs` の `attachments` は、添えたファイルの `id`、`name`、`media_type`、`bytes`。会話を開くときに指示欄へ入れたものは、出さない。
- 画面の口を足すときは、`screens/` に置く。鍵の確かめと入口の検査が、まとめて掛かる。`tests/desk_screens.rs` の `routes` にも足す。

### 準備の状態

データがまだない間は、画面のファイル、`POST /terminal/v1/links`、`POST /api/v1/browsers`、`GET /api/v1/setup`、`GET /api/v1/folders`、`POST /api/v1/setup/data`、`GET /terminal/v1/setup`、`POST /terminal/v1/setup/data` だけに答える。Tailscaleの口は開かない。ほかの `/api/` は、鍵がなければ 401、あれば 409 `setup_needed`。

`POST /api/v1/setup/data` は、`path`（書かなければ今の場所）にデータを作り、`path` を返す。同じ口の番号のまま、ふつうの状態に移る。同期するフォルダに見える所は、`needs` に `accept_synced` を入れて 409 で断るので、`accept_synced: true` を付けて送り直す。相対の場所、`..` のある場所、ネットワークの場所、Gitのリポジトリの中は 400。指定されている場所（`fixed`）とは別の `path` も 400。控えや添付が残っていてDBだけがない所は 409。

### WMHとKBPの分

- **`state` は、どの口でも同じ。** `read`（読めた。`items` が空か、`item` が `null` なら、本当にない）、`unavailable`（取得できない。`why` を出す）、`unlinked`（つないでいない）。読めなかったとき、`items` は空ではなく `null`。空の一覧を「ない」と出してよいのは、`read` のときだけ。
- `said` の `state` は、`said`（利用者の発言がある）、`none`（ない）、`undone`（あったが、取り消した応答。`words` は返す）、`undelivered`（送っていないか、届いたか分からない）、`lost`（会話を消したか、控えから戻して失った）、`not_found`。
- **判断の行**は、`op`、`product`、`what`、`ref`、`state`、`code`、`message`（断られたわけ）、`trouble`（`pending` で、最後に送ったときに分からなかったわけ）、`items`（変わった対象の `ref`、`state`、`rev`）、`warnings`（行われたときの、相手の注意の `code`、`message`、`ref`、`next`。戻せなかったものなど）、`record`（代理の記録を確かめた判断の、記録の番号）、`expect`（下したときの更新番号）、`input`（送る中身。`missing` だけ）、`at`、`finished_at`。`state` は、`pending`、`done`、`conflict`（見た後に変わっていた。読み直して見せ、新しい `operation` で決め直してもらう）、`refused`、`missing`（相手が控えから戻った。`code` が `lost` なら、行われた後に消えた。`restored` なら、結果が分からないまま。今の様子を見て、送り直すか、送らないかを決めてもらう）、`abandoned`（送らないと決めた）。
- **秘密を消す（`erasures`）**：製品ごとの分は、`product`（`wmh`、`kbp`、`acz`）、`state`（`read`、`unavailable`、`unlinked`）、`why`。`read` のときだけ、`found`（`ref`、`field`、`count`）、`count`（その製品の合計）、`pending`、`remaining`、`outside`（消去が届かない所。`together` が真なら、つないだほかの製品の中なので、一緒に消える）、`warnings`。**件数は、製品をまたいで足さない。`whole` が真のときだけ、見つからない文字列を「3製品の中には、ほかにない」と示してよい。** 作業フォルダや、KBPが取り込んだ元の文書のような、製品の外の調べ残しは、`warnings`（`not_checked`、`index_unavailable`）にある。 `needs_count` なら短いので、件数を確かめてもらう。`needs` に `accept_unreachable` があれば、残ることの承知が要る。
- **消去**は、`op`、`reason`、`at`、`now`（今消している製品。動いていなければ `null`）、`products`。製品ごとに、`product`、`state`、`shown`（初めに見せた件数。見られなかったなら `null`）、`result`、`updated_at`。`state` は、`waiting`（まだ呼んでいない）、`unknown`（行われたか分からない）、`done`、`pending`（残りがある。`result.remaining`）、`changed`（見せた時と違うので、消していない）、`refused`（断られた。操作IDがもう使われていて、新しい消去が要るときも）。`result` は、`why` か、見るときと同じ形。`result.outside` には、前に示した所も残す。今の返事にないものには `earlier`（真）が付く。前に示したが、今は確かめられていない、という意味で、なくなったとは言えない。返事がなかったときも付く。`result.again` は、終わりに見たら、また書かれていた件数。`unchecked` は、終わりに見られなかった。`unsure` は、続きで見つからず、消えたのか、文字列が違うのか、分からない。`state` が `waiting` なら、まだ呼んでいないので、正しい文字列で続けられる。`unknown` なら、操作IDを使ってしまったので、続けても呼ばない。新しい消去が要る。続きとして見た（`of`）返事では、製品の `unsure`（真だけ）が、続けても呼ばないことを示す。
- **`position` は、対象と同じ返事で受け取ったものを、`null` でもそのまま渡す。** ほかの返事のものと混ぜない。その対象を読んだ後に相手が控えから戻っていれば、送らずに `conflict`（`code` は `resync`）を返す。`pending` になった後に戻ったと分かれば、`missing`。
- `expect` は、画面に見せたものの `rev` をそのまま渡す。変更案の `ref` には、見せた版を付ける。

| `what` | `input` |
|---|---|
| `question.ask`、`task.add`、`goal.add` | 新しく作る。`ref` と `expect` は書かない（`position` は、一覧と一緒に受け取ったもの）。項目は、WMHの同じ操作のとおり。`title` は要る。問いは `kind` と `text` も。作ったものは、返事の `items` |
| `question.edit`、`task.edit`、`goal.edit` | 直す項目だけ。要点や範囲は、空の文字で消せる。作業の `parent` は、`null` で外す（`reason` も要る） |
| `question.withdraw`、`question.reopen`、`task.correct`、`task.cancel`、`task.reopen`、`goal.abandon`、`goal.reopen` | `reason`。省ける：`task.cancel` の `keep`・`end_runs`、`task.reopen` の `detach` |
| `task.ready`、`goal.start` | なし |
| `goal.assess` | `criterion`、`result`。省ける：`evidence`、`note` |
| `run.settle` | `to`（`unknown`、`failed`、`interrupted`）、`reason` |
| `grant.give` | `right`、`to`。省ける：`may_delegate`、`on_behalf_of` |
| `grant.revoke` | `grant`（権利の番号）。省ける：`reason`。`ref` は、その権利の対象 |
| `visibility` | `ai` か `external`。省ける：`linked`、`reason`。**緩むなら、先に `try` で見せ、その `changes.seen` を、そのまま `seen` に入れる。** なければ `needs` に `seen`、見た後に、緩むものか、送れるようになる先が増えていれば `conflict` |
| `question.answer` | `kind`（`answer` か `counter`）、`text`。省ける：`evidence` |
| `question.conclude` | `choice` か `text`。省ける：`scope`、`evidence`、`for_old_target` |
| `question.defer` | `condition`。省ける：`reason` |
| `task.accept` | `report`。省ける：`meets_current`、`note` |
| `task.return`、`proposal.return`、`proposal.reject` | `reason` |
| `goal.achieve`、`proposal.accept` | 省ける：`note` |
| `review.confirm`、`review.cancel` | `record`（「あなたの番」の `record`）。取り消すときは `reason` も要る。`expect` は渡さない |

- 画面が待っている間に分かった結果は、返事だけで返す。待つのをやめた後に、行われなかったと分かれば、知らせ（`decision_not_made`。`what`、`ref`、`state`、`code`）を出す。
- `ai` と `external` は、利用者に見せる印に使う。利用者が読むので、これで隠さない。

### 担当

- `actor` は、`new`（新しい担当を登録する）、`none`（担当なし）、`wmh:actor/<ID>`（今は使われていない担当）。書かなければ、WMHにつないでいるときは `new`、いないときは `none`。`actor_name` は、`new` の名前。
- 会話の答えの `actor`（`ref`、`name`）は今の担当、`registering` は登録の様子（`name`、`state`、`code`、`message`、`at`、`trouble`）。`state` が `pending` なら答えを待っていて、`trouble` は最後に呼んだときに分からなかったわけ。`refused` なら断られていて、`code` と `message` がそのわけ。
- 登録を待つ間は、`holds` に `actor_pending` が出る。「担当なしで始める」は、`POST …/release` で、この理由を外す。
- **WMHにつないでいなければ、`actor` と `registering` は、欄ごと返さない。** `/actors` と `…/actor`、`none` のほかの `actor` は `unsupported` で断る。
- **続ける、替える**：残るものと失われるものがあれば、会話を止める前に `blocked` で断り、`needs` に `accept`、`detail` に `inputs`（前の会話に残る利用者の入力の数）、`unrecorded`（替えるときの、未記録の決定の数）、`background`（裏の処理が失われるか）を入れる。`accept` を真にして、同じ操作IDで行える。答えの `items` の初めが新しい会話で、`inputs_left` が残した入力の数。
- CLIが終わるのが間に合わなければ `unavailable`。前の会話は止まっていて、担当は移っていない。同じ操作IDで、続きから行える。
- 利用者の担当を結んでいなければ `needs` に `user_actor`。知らせの種類は、`actor_refused`（断られた。`code`）と `actor_free`（待つのをやめた後に登録できた。`actor`）。
- WMHとKBPで決まったことに関わる知らせは、`ruling_without_talk`（届ける会話がない。`ref`、`title`）と `awaited_hidden`（会話が答えを待っているものを、どのプロバイダにも送れない。`ref` は、どれか分からなければ `null`）。会話には見せない。

### 会話からの操作

`/agent/v1/` の口。会話の鍵で呼ぶ。変える操作の本文は、どれも同じ形にする。

```json
{ "operation": "<操作ID>", "claims": { "actor": null, "reader": "ai:claude" }, "ask": {} }
```

| 口 | `ask` | すること |
|---|---|---|
| `POST /agent/v1/send` | `to`、`kind`（`request`、`question`、`notice`）、`confirm`、`task`、`body` | ほかの会話に送る。`task` は、依頼に付けるWMHのTask（版を書いてもよい）。付けたら、`body` は4 KBまで |
| `POST /agent/v1/reply` | `message`、`as`（`accept`、`question`、`answer`、`decline`、`result`）、`body` | 依頼か質問に返す。`body` が空でよいのは `accept` だけ |
| `POST /agent/v1/withdraw` | `message` | 送ったものを取り下げる |
| `POST /agent/v1/thread/start` | `profile`（名前）、`workspace`、`provider`、`title`、`actor`、`actor_name`、`confirm`、`continues`、`replaces`、`accept`、`body` | 起動して、最初の依頼を送る。`continues` か `replaces` に会話を書くと、その会話の担当を続けるか、替える。担当の登録を待つなら、`warnings` に `actor_pending` |
| `POST /agent/v1/thread/start-without-actor` | `thread` | 起動した会話を、登録を待たずに、担当なしで始める |
| `POST /agent/v1/thread/stop` | `thread` | 止める。応答の終わりは待たない |
| `POST /agent/v1/thread/status` | `thread`、`limit`、`after`、`untold` | ほかの会話の様子。読む口なので、`operation` はない |
| `POST /agent/v1/ask` | `body`、`choices` | 利用者に尋ねる。すぐ返り、答えは次の入力で届く |
| `POST /agent/v1/notify` | `body` | 利用者に知らせる。答えは来ない |
| `POST /agent/v1/note/show` | `untold` | この会話の現在地。今のプロバイダに送れなければ、わけを言わずに断る。読む口なので、`operation` はないが、返したものを今のTurnの一覧に残す |
| `POST /agent/v1/note/add`、`change`、`done`、`set` | `expect`、直す中身 | 現在地を直す。`expect` は、見ていた `seen`。返事の `seen` は、直してできた版のもの |
| `POST /agent/v1/now` | `untold` | 今の仕事（Task、現在地、知識）を取り直す。読む口だが、返したものを今のTurnの一覧に残す |

- 返すのは、`items`、`again`、`warnings`（記号 `code`、説明 `message`）。`receiver_held` は、相手が止まっていて、まだ読まないこと。`receiver_unknown` は、それを確かめられなかったこと。`task` を付けた依頼では、`older_version`（書いた版より新しい版が渡る）と `task_lacking`（足りない項目があり、相談として届けた）がある。
- 本文と返事の型は、`acz-cli` の `ask.rs`、`letters.rs`、`threads.rs`、`asks.rs`、`note.rs` にあり、`acz` とサーバーで同じものを使う。
- 様子の答えの `shown` は、題を返した会話とその値。`acz` が、出す前に、会話の値のファイルへ書く。書けなければ、`untold` を付けて頼み直し、どこにも送れるものだけを出す。
- `claims` は、`acz` が引数と環境変数で受け取った名乗り。**使うのは鍵の会話だけ**で、渡したものと違えば `not_permitted` で断る。操作IDの照合より先に確かめる。
- 権限は、保存の中で、今のDBから読む。断ったら、操作IDも残さない。済ませた操作の送り直しには、後で権限が下がっていても、最初の返事を返す。
- 何の操作もできない相手は、今のプロバイダに送れる会話なら `not_permitted`、送れない会話なら、ない相手と同じ `not_found`。起動できないProfileは `not_permitted` で、どこが広いかは返さない。

### Profileと「守ること」

| 欄 | 中身 |
|---|---|
| `name` | 使っているものの間で、一つだけ |
| `instructions`、`with_kbp` | 役割の指示。`with_kbp` は、KBPにつないだときだけ渡す続き。どちらも8 KBまで |
| `run` | `provider`、`model`、`effort`。`others` は、代わりの候補（同じ3つの組の並び）。`env` は、この役割の会話にだけ渡す環境変数の名前で、設定の `pass_names` に足す。`web_search` は、CodexのWebの検索 |
| `permissions` | 操作（`start`、`instruct`、`stop`、`contact`、`merge`）ごとの、相手の範囲（`starter`、`started`、`same_workspace`、`derived_worktree`、`same_project`）の並び |
| `skills`、`context` | スキルの名前と、Contextの方針（`knowledge`、`limits`）。保存だけで、まだ使っていない |

- 見た後にほかの操作で変わっていれば、`conflict` で断る。読み直して、もう一度直す。
- 直したものは、使っている会話でも、次の応答から効く。会話の途中では指示欄が替わらないので、変わった部分を、次の入力に添えて渡す（応答の `added` に出る）。CLIは、同じ会話の続きから開き直す。
- モデルと努力度は、会話の値、その会話のプロバイダについてProfileに書いた値、プロバイダの初めの値の順に決まる。

### 長くかかる仕事

`{"kind", "of", "at", "state", "step", "result", "why"}`。`of` は、リポジトリか許可の番号。`state` は `running`、`done`、`failed`。凍結と解除は、後から頼んだ方だけが残る。サーバーが落ちるか、始め直すと消えるので、そのときは、リポジトリの `frozen_at` と、許可の `send_state` を見る。

| `kind` | `result` |
|---|---|
| `look` | `places`（場所と、保存していない変更の数 `unsaved`。`null` は、作業フォルダでないか、調べられない）、`gone`（見つからない場所と、わけ） |
| `freeze` | `check` と同じもの。加えて、`still_running`（待っても終わらなかった会話。動いている間は、前から開いているファイルへ書ける）。待つ間の `step` は `stopping`、OSの設定を付けている間は `banning` |
| `thaw`、`check` | `done`、`places`、`unreached`（できなかった場所と、わけ）、`more`（載せ切れなかった数）。`check` の `done` は「調べ終えた」の意味で、凍結できているとは限らない。凍結できているかは、`unreached` が空で、`more` が0かで見る |
| `push` | `send_state`（`sent`、`failed`、`unknown`、`settled`（待つ間に決まった）） |

### 変化の知らせ

`GET /api/v1/changes?ticket=<札>` を、WebSocketでつなぐ。何が変わったかだけが届くので、画面が読み直す。

| `kind` | 欄 | 読み直すもの |
|---|---|---|
| `hello`、`resync` | | すべて。つながった直後と、届いていないものがあるとき |
| `thread` | `thread` | 会話の行、応答、記録。知らせの数も変わり得る。応答の途中に保存した記録は知らせないので、開いている会話では、応答が終わるまで、間を空けて続きを読む |
| `link` | `thread`、`link` | CLIの様子は、欄のとおり |
| `text` | `thread`、`turn`、`text` | 書いている途中の文章の続き。`{"watch": "<会話>"}` を送った画面にだけ届く。保存した記録が原本 |
| `decisions` | | 送った判断と、「あなたの番」 |
| `outside` | | 「あなたの番」のWMHとKBPの分。どちらかの変化を読んだとき |
| `erased` | | すべて。前に読んだものは、合わせずに捨てる。知らせを受けられなかった分は、`state` の `erased` か `generation` が前と違うことで分かる。`words` が変わったら、書きかけも捨てる |
| `approvals`、`notices`、`workspaces`、`repositories`、`works`、`erasures`、`settings`、`profiles`、`browsers` | | それぞれの一覧。`profiles` には、共通の指示も入る。`workspaces` と `approvals` では、知らないリポジトリが増えていることもある。`settings` は、設定と、pushの検査の設定（許すアドレス、ホスト、探す語）。`browsers` は、覚えたブラウザと、番号の様子 |

- サーバーを止めるときと、始め直すときは、番号1012で閉じる。札を取り直して、つなぎ直す。
- つながっている画面は、実行係を持たない。持たせると、始め直しと停止を待たせる。

## 画面

`apps/web` を `npm run build` で組み立てたもの。実行ファイルの隣の `web/` に置く。開発のときは `--web apps/web/dist` で、組み立てた所を直に使える。始めるときに一度だけ読むので、組み立て直したら、サーバーを始め直す。

画面のソースは `apps/web/src/desk/`。

| 場所 | 受け持つこと |
|---|---|
| `api.ts` | 口を呼ぶ。鍵、操作ID、返事がないときの送り直し |
| `live.ts` | 読んだものと、変化の知らせ。変わったものだけを読み直す。消したか、控えから戻したら、すべて捨てて読み直す |
| `App.tsx` | 画面の枠（上の帯、設定） |
| `Yours.tsx`、`Notices.tsx` | 「あなたの番」のページ、知らせの画面（会話ごとのまとめ） |
| `TalkList.tsx`、`TalkView.tsx`、`Turn.tsx`、`Detail.tsx` | 会話の一覧と、開いた会話、応答の「くわしく」 |
| `Side.tsx`、`Note.tsx` | 右の欄（現在地、この会話を送れる先、CLI、担当） |
| `TurnOps.tsx`、`TalkOps.tsx`、`opsParts.tsx`、`ops.css` | 会話を変える操作（巻き戻し、分岐、続ける、担当を替える、保管）の窓、続きの会話の知らせ、保管した会話の並び |
| `Holds.tsx`、`Composer.tsx` | 止めている理由と次にできること、待っている入力と入力欄 |
| `Dialogs.tsx`、`Blocked.tsx`、`NewTalk.tsx` | CLIを閉じる前とプロバイダの切替の窓（送れない番号を選ぶ所）、会話を作る窓と担当を選び直す窓 |
| `Permits.tsx`、`Places.tsx` | 許可と問いの欄、pushの確認、まとめての許し、作業場所と凍結 |
| `steady.tsx` | 一覧が変わっても、読んでいる所と押そうとしているボタンを動かさない |
| `words.ts` | 記号を、画面の言葉にする |
| `yours.ts`、`permit.ts`、`notices.ts` | 「あなたの番」の並びと残し方、実行の許可の文と見えない文字の印、知らせのまとめ方。単独で試験する |
| `state.ts`、`given.ts`、`switching.ts`、`ops.ts` | 会話の様子（言葉、あなたの番、読んでいない返事、一覧の組分け、止めている理由の次の手）、渡したものの言葉、切替で番号を選ぶ決まり、会話を変える操作の数え方。画面の部品から離してあり、単独で試験する |

利用者、エージェント、リポジトリから来た文は、Reactの文字として出す。エージェントの返事は、`src/markdown.ts` でMarkdownの形にする（HTMLは解釈せず、画像は読み込まない）。

## 試験

`tests/common/live.rs` の `House` が、一時フォルダのデータと偽のCLIで、本物の実行ファイルを動かす。偽のCLIの台本は、作業フォルダに `fake-cli.jsonl` の名前で置く。

画面の通しの試験は `tests/desk_browser.rs`。画面のないEdgeを、一時フォルダのプロファイルで動かし、DevToolsの口から押して、読む。`apps/web/dist` かEdgeがなければ飛ばし、画面のソースより古ければ落とす。

会話と記録が多いときの速さは、`desk_speed` で測る（`--ignored`）。会話の一覧は、全部の応答を数えるので、一つの会話だけが変わったときは、その会話の行を読み直す。
