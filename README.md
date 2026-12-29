# Agent Commander Zeus

複数のAIエージェントを起動し、会話、依頼、引き継ぎを管理する、ローカルのアプリ。Claude Code、Codex、agyを、同じ画面で扱う。略称はACZ。

[English](README.en.md)

> Windowsで最小版が動きます。画面で、会話とプロバイダの切り替え、許可とpushの確認、WMHとKBPの判断、担当と依頼、作業場所の凍結、3製品の控えと復元まで扱えます。約束の束 `0.9-r17`（全155シナリオ）をWindowsで合格済みです。Linux・macOSでは未検証です。

## 目指すこと

- 会話、モデル、プロバイダが替わっても、仕事の続きができる。
- AIには、今回の作業に要る情報だけを渡し、何を渡したかを後から確かめられる。
- エージェント同士の依頼で、内容の抜けと、返し忘れに気付ける。
- 利用者は、いつでも見て、止めて、直せる。

WMH（Work Manager Hades、業務の管理）と、KBP（Knowledge Broker Poseidon、知識の管理）につなげて使える。どちらもなくても、会話、切替、依頼、権限の確認まで動く。

## 安全の考え方

- 待ち受けは、このPCの中だけ。テレメトリや、外部の資源の読み込みは行わない。
- 会話と設定は、このPCのデータベースに置く。
- pushや公開は、確認を省く設定でも確かめる。pushだけは、非公開のリポジトリの同じブランチを、時間を決めてまとめて許せる。

## 作り方

RustとNode.jsが要る。

```sh
cd apps/web && npm ci && npm run build && cd ../..
cargo build --release
```

`target/release/` に、サーバーの `acz-server`、端末で使う `acz`、エージェントのpushを受ける `git-remote-acz` ができる。三つは、同じフォルダに置いて使う。

## 始め方

Gitと、使うプロバイダのCLI（`claude`、`codex`、`agy`）が要る。CLIには、先にログインしておく。

```sh
# 1. サーバーを始める。データがまだなければ、準備の状態で始まる
target/release/acz-server --web apps/web/dist

# 2. 別の端末で、画面を開く。初めは、画面が初めの設定を順に尋ねる
target/release/acz open
```

3. 画面の「作業場所」でフォルダを登録し、「会話」で会話を作る。

初めの設定は、端末の `target/release/acz setup` でも行える（作業場所の登録は画面で行う）。

- `acz open` は、ブラウザごとに最初の一度だけ要る。リンクは60秒の間に一度だけ使える。次からは `http://127.0.0.1:4420/` で開ける。
- 止めるときは、サーバーの端末でCtrl-Cを押す。応答が終わるのを待って止まる。もう一度押すと、応答をやめさせて止まる。
- データの場所は `--data <場所>` か環境変数 `ACZ_DATA` で、設定のフォルダは `ACZ_CONFIG` で変えられる。設定の例は [acz.example.toml](acz.example.toml)。

## WMHとKBPをつなぐ

使うときだけでよい。

1. `wmh` と `kbp` の実行ファイルを、`PATH` の通ったフォルダに置く。別の場所に置くなら、`acz.toml` の `[programs]` の `wmh`、`kbp` に、絶対パスを書く。
2. サーバーを始め直す（`PATH` や `acz.toml` は、始めるときに読む）。
3. 画面の初めの設定か「設定」の「WMHとKBP」で、データを作り（あれば、そのまま使う）、つないで、利用者の担当を結ぶ。端末の `target/release/acz setup` でも行える。

WMHを、ACZやKBPの自動処理の担当ができる前の控えに戻したときは、同じ画面（か `acz setup`）の「つなぎ直す」で、担当を作り直す。利用者の担当が、戻したWMHの管理者であることが要る。KBPの分には、`kbp actor automation` のある版のKBPが要る。

## 控えと書き出し

```sh
target/release/acz backup create --as wmh:actor/<ID>        # 控えを作る
target/release/acz backup list                              # 控えの一覧
target/release/acz backup verify <控えの番号>               # 壊れていないかを確かめる（戻せるかは、下の --dry-run）
target/release/acz backup restore <控えの番号> --as wmh:actor/<ID> --dry-run   # 戻すと何が起きるか
# WMHとKBPもつないでいるときは、`--only wmh,kbp,acz`（全部）か `--only acz` を付けて、戻す製品を選ぶ
target/release/acz export --to <まだないフォルダ> --as wmh:actor/<ID>          # 全部の会話を書き出す
```

戻すときは、サーバーを止めてから、`--dry-run` を外して行う。WMHにつないでいないACZでは、`--as` を省ける。くわしくは `acz backup --help`。

## 文書

| 文書 | 内容 |
|---|---|
| [docs/DESIGN.md](docs/DESIGN.md) | 基本設計。何をするか |
| [docs/DETAIL.md](docs/DETAIL.md) | 詳細設計。どう作るか、守る決まり |
| [docs/REASONS.md](docs/REASONS.md) | 決めた理由 |
| [crates/server/README.md](crates/server/README.md) | 画面が使う口、画面の作り |
| [models/README.md](models/README.md) | 決まりを調べたTLA+のモデル |
| [AGENTS.md](AGENTS.md) | 開発の決まり |

## ライセンス

Apache License 2.0。[LICENSE](LICENSE) を参照。

画面の構成はT3 Codeを参考にした。同プロジェクトとは関係がなく、承認も受けていない。
