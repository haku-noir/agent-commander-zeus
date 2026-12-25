# Agent Commander Zeus

A local app that launches several AI agents and manages their conversations, requests and hand-overs. It handles Claude Code, Codex and agy in one screen. ACZ for short.

[日本語](README.md)

> Work in progress. A small screen lets you try conversations, permissions, push confirmations and freezing a workspace. Not ready for everyday work.

## Goals

- Keep working when the conversation, model or provider changes.
- Give an AI only what the current task needs, and let you check later what was given.
- Notice missing details and forgotten replies when agents ask each other for work.
- Let you look, stop and correct at any time.

ACZ can work with WMH (Work Manager Hades, work management) and KBP (Knowledge Broker Poseidon, knowledge management). Without them, conversations, switching, requests and permission checks still work.

## Safety

- The server listens on this computer only. No telemetry, no external resources.
- Conversations and settings stay in a database on this computer.
- Pushing and publishing are confirmed even in modes that skip confirmations. Pushes to one branch of a private repository can be allowed together for a limited time.

## Build

You need Rust and Node.js.

```sh
cd apps/web && npm ci && npm run build && cd ../..
cargo build --release
```

This puts `acz-server` (the server), `acz` (the terminal command) and `git-remote-acz` (receives pushes from agents) in `target/release/`. Keep the three in the same folder.

## Getting started

You need Git and the CLIs of the providers you use (`claude`, `codex`, `agy`), already signed in.

```sh
# 1. Create the data (only once). It prints where
target/release/acz-server --create

# 2. Start the server
target/release/acz-server --web apps/web/dist

# 3. In another terminal, open the screen
target/release/acz open
```

4. Register a folder under 「作業場所」 (workspaces), then start a conversation under 「会話」. The screen is in Japanese.

- Each browser needs `acz open` only the first time. A link works once, within 60 seconds. After that, open `http://127.0.0.1:4420/`.
- To stop, press Ctrl-C in the server's terminal. It waits for the current answers; press it again to interrupt them.
- Use `--data <folder>` or `ACZ_DATA` to change where the data is, and `ACZ_CONFIG` for the settings folder. See [acz.example.toml](acz.example.toml).
- `--create` is a development entry, used only until the first-time setup screen exists.

The documents under `docs/` are written in Japanese.

## License

Apache License 2.0. See [LICENSE](LICENSE).

The screen layout was inspired by T3 Code. This project is not affiliated with or endorsed by it.
