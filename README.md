# Agent Commander Zeus

複数のAIエージェントを起動し、会話、依頼、引き継ぎを管理する、ローカルのアプリ。Claude Code、Codex、agyを、同じ画面で扱う。略称はACZ。

[English](README.en.md)

> 開発中です。まだ使える状態ではありません。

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

## 文書

| 文書 | 内容 |
|---|---|
| [docs/DESIGN.md](docs/DESIGN.md) | 基本設計。何をするか |
| [docs/DETAIL.md](docs/DETAIL.md) | 詳細設計。どう作るか、守る決まり |
| [docs/REASONS.md](docs/REASONS.md) | 決めた理由 |
| [models/README.md](models/README.md) | 決まりを調べたTLA+のモデル |
| [AGENTS.md](AGENTS.md) | 開発の決まり |

## ライセンス

Apache License 2.0。[LICENSE](LICENSE) を参照。

画面の構成はT3 Codeを参考にした。同プロジェクトとは関係がなく、承認も受けていない。
