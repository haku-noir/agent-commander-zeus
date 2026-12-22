# Agent Commander Zeus

A local app that launches several AI agents and manages their conversations, requests and hand-overs. It handles Claude Code, Codex and agy in one screen. ACZ for short.

[日本語](README.md)

> Work in progress. Not usable yet.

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

The documents under `docs/` are written in Japanese.

## License

Apache License 2.0. See [LICENSE](LICENSE).

The screen layout was inspired by T3 Code. This project is not affiliated with or endorsed by it.
