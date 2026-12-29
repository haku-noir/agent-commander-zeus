# Agent Commander Zeus

A local app that launches several AI agents and manages their conversations, requests and hand-overs. It handles Claude Code, Codex and agy in one screen. ACZ for short.

[日本語](README.md)

> The minimal version works on Windows. The screen covers conversations and switching providers, permission and push confirmations, WMH and KBP decisions, assignees and requests, freezing a workspace, and coordinated backup and restore across the three products. Verified on Windows against contract bundle `0.9-r17` (all 155 scenarios passed). Linux and macOS are not yet verified.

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
# 1. Start the server. Without data yet, it starts ready to be set up
target/release/acz-server --web apps/web/dist

# 2. In another terminal, open the screen. The first time, the screen walks you through the setup
target/release/acz open
```

3. Register a folder under 「作業場所」 (workspaces), then start a conversation under 「会話」. The screen is in Japanese.

The first-time setup can also be done with `target/release/acz setup` in a terminal (register the workspace on the screen).

- Each browser needs `acz open` only the first time. A link works once, within 60 seconds. After that, open `http://127.0.0.1:4420/`.
- To stop, press Ctrl-C in the server's terminal. It waits for the current answers; press it again to interrupt them.
- Use `--data <folder>` or `ACZ_DATA` to change where the data is, and `ACZ_CONFIG` for the settings folder. See [acz.example.toml](acz.example.toml).

## Connecting WMH and KBP

Only if you use them.

1. Put the `wmh` and `kbp` executables in a folder on your `PATH`. To keep them elsewhere, write their absolute paths as `wmh` and `kbp` under `[programs]` in `acz.toml`.
2. Restart the server (`PATH` and `acz.toml` are read when it starts).
3. In the first-time setup, or under 「設定」 (settings) → 「WMHとKBP」, create their data (existing data is used as it is), connect them and choose who you are. `target/release/acz setup` in a terminal does the same.

## Backup and export

```sh
target/release/acz backup create --as wmh:actor/<ID>        # make a backup
target/release/acz backup list                              # list backups
target/release/acz backup verify <backup number>            # check that it can be used
target/release/acz backup restore <backup number> --as wmh:actor/<ID> --dry-run   # show what restoring would do
# With WMH and KBP connected, add `--only wmh,kbp,acz` (all) or `--only acz` to choose what to restore
target/release/acz export --to <new folder> --as wmh:actor/<ID>                  # export every conversation
```

To restore, stop the server, then run it without `--dry-run`. Without WMH, `--as` can be left out. See `acz backup --help`.

The documents under `docs/` are written in Japanese.

## License

Apache License 2.0. See [LICENSE](LICENSE).

The screen layout was inspired by T3 Code. This project is not affiliated with or endorsed by it.
