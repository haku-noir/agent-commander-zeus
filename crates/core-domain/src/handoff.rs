//! 別のプロバイダへ会話を引き継ぐための文章（引継ぎパケット）を作る。
//!
//! パケットは、切替元のプロバイダに要約させず、保存してある記録と作業場所の状態から、
//! 決まった手順で組み立てる。同じ材料からは、いつも同じパケットができる。
//!
//! 大きさは、トークンとバイトの両方で抑える。トークン数は、トークナイザを使わずに
//! 多めに見積もる（UTF-8 の 1 バイトを 1 トークンと数える）。

use serde::{Deserialize, Serialize};

/// トークンの上限の既定値と、設定できる範囲。
pub const DEFAULT_MAX_TOKENS: usize = 16_000;
pub const MIN_MAX_TOKENS: usize = 1_024;
pub const MAX_MAX_TOKENS: usize = 64_000;
/// バイト数の上限。トークンの上限をいくつにしても、これを超えない。
pub const MAX_BYTES: usize = 64_000;
/// 添付 1 件を、トークンいくつと見積もるか。
pub const IMAGE_TOKENS: usize = 8_192;
pub const ATTACHMENT_TOKENS: usize = 4_096;
/// 試験の結果として載せる、末尾の行数。
pub const TEST_TAIL_LINES: usize = 30;

/// パケットの先頭の行。受け取った側が、引継ぎだと分かるようにする。
pub const PACKET_HEADING: &str = "# ACZ 引継ぎ";

const CUT_MARK: &str = "\n…（以下省略）";

/// パケットの大きさの上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandoffLimits {
    pub max_tokens: usize,
    pub max_bytes: usize,
}

impl Default for HandoffLimits {
    fn default() -> Self {
        Self::with_max_tokens(DEFAULT_MAX_TOKENS)
    }
}

impl HandoffLimits {
    /// トークンの上限を指定する。設定できる範囲に収める。
    pub fn with_max_tokens(max_tokens: usize) -> Self {
        Self {
            max_tokens: max_tokens.clamp(MIN_MAX_TOKENS, MAX_MAX_TOKENS),
            max_bytes: MAX_BYTES,
        }
    }

    /// 文章に使える大きさ。1 バイトを 1 トークンと数えるので、2 つの上限の小さい方になる。
    fn budget(&self) -> usize {
        self.max_tokens.min(self.max_bytes)
    }
}

/// 文章のトークン数の見積もり。
pub fn estimate_tokens(text: &str) -> usize {
    text.len()
}

/// 発言に付いていた添付の種類。中身は引き継がず、要約と見積もりに使う。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Image,
    Audio,
    Video,
    Document,
    Text,
    Other,
}

impl AttachmentKind {
    pub fn tokens(self) -> usize {
        match self {
            AttachmentKind::Image => IMAGE_TOKENS,
            _ => ATTACHMENT_TOKENS,
        }
    }
}

/// 会話の 1 回の発言。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffTurn {
    pub seq: i64,
    /// 話者（`user`、`coordinator`、`claude`、`codex`、`agy` など）。
    pub speaker: String,
    pub text: String,
    pub attachments: Vec<AttachmentKind>,
}

/// パケットの材料。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HandoffInput {
    pub from_provider: String,
    pub to_provider: String,
    pub cwd: String,
    pub branch: Option<String>,
    pub git_status: String,
    pub git_diff_stat: String,
    pub recent_commits: Vec<String>,
    /// 回答待ちの問いと許可の題。
    pub open_items: Vec<String>,
    /// 並列作業の観測結果。会話の省略に左右されないよう独立して載せる。
    pub parallel: Vec<String>,
    /// 直近に確定した決定。
    pub recent_decisions: Vec<String>,
    /// 会話。古い順。
    pub turns: Vec<HandoffTurn>,
    /// スレッドの最初のイベントの番号。省いた範囲を示すのに使う。
    pub first_seq: i64,
    pub changed_files: Vec<String>,
    pub failed_commands: Vec<String>,
    /// 最新の試験の出力。末尾だけを載せる。
    pub test_output: Option<String>,
}

/// できあがったパケット。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HandoffPacket {
    pub text: String,
    pub estimated_tokens: usize,
    pub bytes: usize,
    /// 載せなかった会話の範囲（イベントの番号、両端を含む）。
    pub omitted: Option<(i64, i64)>,
    /// 載せた発言の数と、材料にあった発言の数。
    pub included_turns: usize,
    pub total_turns: usize,
}

/// 話者の札。
pub fn speaker_tag(speaker: &str) -> String {
    match speaker {
        "user" => "[User]".into(),
        "auto_resume" => "[ACZ 自動再開]".into(),
        "coordinator" => "[Coordinator]".into(),
        "claude" => "[Claude]".into(),
        "codex" => "[Codex]".into(),
        "agy" => "[Agy]".into(),
        other => format!("[{other}]"),
    }
}

/// 文字の境界で、指定したバイト数以下に切る。
fn cut(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// 上限に収まるように切り、切ったときは印を付ける。
fn fit(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let room = max_bytes.saturating_sub(CUT_MARK.len());
    format!("{}{CUT_MARK}", cut(text, room).trim_end())
}

fn is_secret_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "api-key",
        "authorization",
    ]
    .iter()
    .any(|word| key.contains(word))
}

fn looks_like_secret(word: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "sk-",
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "AKIA",
        "AIza",
    ];
    let trimmed = word.trim_matches(|c: char| "\"'`,;()[]{}".contains(c));
    PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix) && trimmed.len() >= prefix.len() + 8)
        || trimmed.starts_with("-----BEGIN")
}

/// 秘密らしい文字列を伏せる。鍵の形をした語と、`password=...` のような値を対象にする。
pub fn redact_secrets(text: &str) -> String {
    const MASK: &str = "[伏せた値]";
    let mut out = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let mut after_bearer = false;
        for (position, word) in line.split(' ').enumerate() {
            if position > 0 {
                out.push(' ');
            }
            let is_token = std::mem::take(&mut after_bearer) && !word.is_empty();
            let masked = if is_token || looks_like_secret(word) {
                MASK.to_string()
            } else if let Some((key, value)) = word.split_once(['=', ':'])
                && !value.is_empty()
                && is_secret_key(key)
            {
                format!("{key}{}{MASK}", &word[key.len()..key.len() + 1])
            } else {
                word.to_string()
            };
            after_bearer = word.eq_ignore_ascii_case("bearer");
            out.push_str(&masked);
        }
    }
    out
}

/// 文章の末尾の行だけを取り出す。
pub fn tail_lines(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.trim_end().lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

fn bullets(items: &[String]) -> String {
    items
        .iter()
        .map(|item| format!("- {item}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn section(title: &str, body: &str) -> String {
    format!("## {title}\n{}\n", body.trim_end())
}

/// 節ごとの、全体に対する取り分（千分率）。上限が 16,000 のとき、順に
/// 1,500、1,500、1,000、9,000、2,500、500 になる。
const SHARE_HEADER: usize = 94;
const SHARE_WORKSPACE: usize = 94;
// 並列作業がある場合だけ会話の取り分から充てる。
const SHARE_PARALLEL: usize = 180;
const SHARE_OPEN: usize = 62;
const SHARE_TRAIL: usize = 156;
const SHARE_RECALL: usize = 31;

fn share(budget: usize, per_mille: usize) -> usize {
    budget * per_mille / 1000
}

fn header(input: &HandoffInput) -> String {
    // 同じプロバイダの新しいセッションへ渡すとき（巻き戻し、分岐、再開の失敗）は、言い方を変える。
    let opening = if input.from_provider == input.to_provider {
        "新しいセッションで、これまでの作業の続きから始めます。以下は、アプリが記録から組み立てた現在の状況です。".to_string()
    } else {
        format!(
            "{} から {} へ、作業を引き継ぎます。以下は、アプリが記録から組み立てた現在の状況です。",
            input.from_provider, input.to_provider
        )
    };
    let mut lines = vec![opening, format!("- 作業フォルダ: {}", input.cwd)];
    if let Some(branch) = &input.branch {
        lines.push(format!("- ブランチ: {branch}"));
    }
    lines.join("\n")
}

fn workspace(input: &HandoffInput) -> String {
    let or_none = |text: &str| {
        if text.trim().is_empty() {
            "（なし）".to_string()
        } else {
            text.trim_end().to_string()
        }
    };
    format!(
        "### 変更のあるファイル（git status --short）\n{}\n### 変更の量（git diff --stat）\n{}\n### 直近のコミット\n{}",
        or_none(&input.git_status),
        or_none(&input.git_diff_stat),
        or_none(&input.recent_commits.join("\n")),
    )
}

fn open_items(input: &HandoffInput) -> String {
    let mut parts = Vec::new();
    if input.open_items.is_empty() {
        parts.push("回答待ちの問いと許可はありません。".to_string());
    } else {
        parts.push(format!("### 回答待ち\n{}", bullets(&input.open_items)));
    }
    if !input.recent_decisions.is_empty() {
        parts.push(format!(
            "### 直近に確定した決定\n{}",
            bullets(&input.recent_decisions)
        ));
    }
    parts.join("\n")
}

fn tool_trail(input: &HandoffInput) -> String {
    let mut parts = Vec::new();
    if !input.changed_files.is_empty() {
        parts.push(format!(
            "### 変更したファイル\n{}",
            bullets(&input.changed_files)
        ));
    }
    if !input.failed_commands.is_empty() {
        parts.push(format!(
            "### 失敗したコマンド\n{}",
            bullets(&input.failed_commands)
        ));
    }
    if let Some(output) = input
        .test_output
        .as_deref()
        .filter(|o| !o.trim().is_empty())
    {
        parts.push(format!(
            "### 最新の試験の結果（末尾 {TEST_TAIL_LINES} 行）\n{}",
            tail_lines(output, TEST_TAIL_LINES)
        ));
    }
    if parts.is_empty() {
        "記録に残るツールの実行はありません。".into()
    } else {
        parts.join("\n")
    }
}

fn render_turn(turn: &HandoffTurn, text: &str) -> String {
    let attachments = if turn.attachments.is_empty() {
        String::new()
    } else {
        let kinds = turn
            .attachments
            .iter()
            .map(|a| match a {
                AttachmentKind::Image => "画像",
                AttachmentKind::Audio => "音声",
                AttachmentKind::Video => "動画",
                AttachmentKind::Document => "文書",
                AttachmentKind::Text => "テキスト",
                AttachmentKind::Other => "ファイル",
            })
            .collect::<Vec<_>>()
            .join("、");
        format!(
            "（添付 {} 件は引き継ぎません。種類は{kinds}）",
            turn.attachments.len()
        )
    };
    format!(
        "{} {}{attachments}",
        speaker_tag(&turn.speaker),
        text.trim_end()
    )
}

fn turn_cost(turn: &HandoffTurn, rendered: &str) -> usize {
    estimate_tokens(rendered) + 1 + turn.attachments.iter().map(|a| a.tokens()).sum::<usize>()
}

/// 引継ぎパケットを作る。
///
/// 節は、優先する順に、見出しと作業の文脈、作業場所の状態、回答待ちと決定、直近の会話、
/// 主なツールの足跡、省いた範囲の案内。会話は、新しい発言から順に、入るだけ載せる。
/// 載せきれなかった古い発言は、番号の範囲と、それを読むコマンドを案内する。
pub fn build_handoff(input: &HandoffInput, limits: HandoffLimits) -> HandoffPacket {
    let budget = limits.budget();
    let heading = format!("{PACKET_HEADING}\n");
    // 必須の節（1、3、6）は、上限が小さくても最低限の広さを確保する。
    let at_least = |per_mille: usize, floor: usize, percent: usize| {
        share(budget, per_mille).max(floor.min(budget * percent / 100))
    };
    let header_part = section(
        "1. 概要と作業の文脈",
        &fit(
            &redact_secrets(&header(input)),
            at_least(SHARE_HEADER, 700, 45),
        ),
    );
    let open_part = section(
        "3. 回答待ちと決定",
        &fit(
            &redact_secrets(&open_items(input)),
            at_least(SHARE_OPEN, 300, 15),
        ),
    );
    let recall_room = at_least(SHARE_RECALL, 220, 15);
    const TITLES: usize = 96;
    let mandatory = heading.len() + header_part.len() + open_part.len() + recall_room + TITLES;

    // 必須でない節（2、並列作業、5）は、残りの広さの範囲で載せる。狭すぎるときは、節ごと省く。
    let optional = |title: &str, body: String, per_mille: usize, used: usize| {
        let left = budget.saturating_sub(mandatory + used);
        let room = share(budget, per_mille).min(left / 3);
        if room < 120 {
            String::new()
        } else {
            section(title, &fit(&redact_secrets(&body), room))
        }
    };
    let parallel = if input.parallel.is_empty() {
        String::new()
    } else {
        optional(
            "並列作業の状態",
            bullets(&input.parallel),
            SHARE_PARALLEL,
            0,
        )
    };
    let workspace_part = optional(
        "2. 作業場所の状態",
        workspace(input),
        SHARE_WORKSPACE,
        parallel.len(),
    );
    let trail = optional(
        "5. 主なツールの足跡",
        tool_trail(input),
        SHARE_TRAIL,
        workspace_part.len() + parallel.len(),
    );
    let fixed = [header_part, workspace_part, parallel, open_part];

    // 会話に使えるのは、ほかの節が使わなかった残り。
    let used: usize = mandatory + fixed[1].len() + fixed[2].len() + trail.len();
    let mut room = budget.saturating_sub(used);

    // 新しい発言から順に、入るだけ載せる。
    let mut included: Vec<String> = Vec::new();
    let mut first_included: Option<usize> = None;
    for (index, turn) in input.turns.iter().enumerate().rev() {
        let text = redact_secrets(&turn.text);
        let rendered = render_turn(turn, &text);
        let cost = turn_cost(turn, &rendered);
        if cost <= room {
            room -= cost;
            included.push(rendered);
            first_included = Some(index);
            continue;
        }
        // いちばん新しい発言だけは、入りきらなくても、切り詰めて載せる。
        if included.is_empty() {
            let extra: usize = turn.attachments.iter().map(|a| a.tokens()).sum();
            let text_room = room.saturating_sub(extra.min(room / 2) + 64);
            if text_room > CUT_MARK.len() + 16 {
                included.push(render_turn(turn, &fit(&text, text_room)));
                first_included = Some(index);
            }
        }
        break;
    }
    included.reverse();

    let omitted = match first_included {
        Some(0) => None,
        Some(index) => Some((input.first_seq, input.turns[index].seq - 1)),
        None if input.turns.is_empty() => None,
        None => Some((input.first_seq, input.turns[input.turns.len() - 1].seq)),
    };
    let conversation = if included.is_empty() {
        "載せられる会話はありません。".to_string()
    } else {
        included.join("\n")
    };
    let recall = match omitted {
        Some((from, to)) if from <= to => format!(
            "これより前の記録は省きました（seq {from}..{to} omitted）。必要なら、次で読めます。\n\
             acz read --from-seq {from} --to-seq {to}"
        ),
        _ => "省いた会話はありません。".to_string(),
    };

    let mut text = heading;
    for part in &fixed {
        text.push_str(part);
    }
    text.push_str(&section("4. 直近の会話", &conversation));
    text.push_str(&trail);
    text.push_str(&section("6. 省いた範囲", &fit(&recall, recall_room)));

    // 見積もりのずれで上限を超えたときの最後の守り。末尾を切ってでも、上限は超えない。
    if text.len() > limits.max_bytes.min(budget) {
        text = fit(&text, limits.max_bytes.min(budget));
    }
    let attachment_tokens: usize = first_included
        .map(|index| {
            input.turns[index..]
                .iter()
                .flat_map(|turn| &turn.attachments)
                .map(|a| a.tokens())
                .sum()
        })
        .unwrap_or(0);
    HandoffPacket {
        estimated_tokens: estimate_tokens(&text) + attachment_tokens,
        bytes: text.len(),
        omitted: omitted.filter(|(from, to)| from <= to),
        included_turns: included.len(),
        total_turns: input.turns.len(),
        text,
    }
}

/// 元のプロバイダへ戻るときの、差分だけのパケットを作る。
///
/// 相手は前の会話を覚えているので、離れていた間の発言と、いまの変更の量だけを渡す。
pub fn build_delta(input: &HandoffInput, since_seq: i64, limits: HandoffLimits) -> HandoffPacket {
    let budget = limits.budget();
    let turns: Vec<&HandoffTurn> = input.turns.iter().filter(|t| t.seq > since_seq).collect();
    let head = format!(
        "{PACKET_HEADING}（差分）\n{} で進めていた作業を、{} に戻します。\
         前回の続きから、離れていた間の出来事だけを伝えます。\n",
        input.from_provider, input.to_provider
    );
    let stat = section(
        "いまの変更の量（git diff --stat）",
        &fit(
            &redact_secrets(input.git_diff_stat.trim_end()),
            share(budget, SHARE_WORKSPACE),
        ),
    );
    let parallel = if input.parallel.is_empty() {
        String::new()
    } else {
        section(
            "並列作業の状態",
            &fit(
                &redact_secrets(&bullets(&input.parallel)),
                share(budget, SHARE_PARALLEL),
            ),
        )
    };
    let mut room = budget.saturating_sub(head.len() + stat.len() + parallel.len() + 128);
    let mut included = Vec::new();
    let mut first_included = None;
    for (index, turn) in turns.iter().enumerate().rev() {
        let rendered = render_turn(turn, &redact_secrets(&turn.text));
        let cost = turn_cost(turn, &rendered);
        if cost > room {
            break;
        }
        room -= cost;
        included.push(rendered);
        first_included = Some(index);
    }
    included.reverse();
    let omitted = match (first_included, turns.first()) {
        (Some(0), _) | (_, None) => None,
        (Some(index), Some(_)) => Some((since_seq + 1, turns[index].seq - 1)),
        (None, Some(_)) => Some((since_seq + 1, turns[turns.len() - 1].seq)),
    };
    let mut body = if included.is_empty() {
        "離れていた間の発言はありません。".to_string()
    } else {
        included.join("\n")
    };
    if let Some((from, to)) = omitted {
        body.push_str(&format!(
            "\n（seq {from}..{to} omitted。acz read --from-seq {from} --to-seq {to} で読めます）"
        ));
    }
    let mut text = head;
    text.push_str(&parallel);
    text.push_str(&section("離れていた間の会話", &body));
    text.push_str(&stat);
    if text.len() > budget {
        text = fit(&text, budget);
    }
    HandoffPacket {
        estimated_tokens: estimate_tokens(&text),
        bytes: text.len(),
        omitted,
        included_turns: included.len(),
        total_turns: turns.len(),
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(seq: i64, speaker: &str, text: &str) -> HandoffTurn {
        HandoffTurn {
            seq,
            speaker: speaker.into(),
            text: text.into(),
            attachments: Vec::new(),
        }
    }

    fn input(turns: Vec<HandoffTurn>) -> HandoffInput {
        HandoffInput {
            from_provider: "claude".into(),
            to_provider: "codex".into(),
            cwd: "worktrees/w-1".into(),
            branch: Some("work/w-1".into()),
            git_status: " M src/lib.rs".into(),
            git_diff_stat: " src/lib.rs | 2 +-".into(),
            recent_commits: vec!["abc1234 最初のコミット".into()],
            first_seq: 1,
            turns,
            ..HandoffInput::default()
        }
    }

    fn long_conversation(count: i64, bytes_each: usize) -> Vec<HandoffTurn> {
        (1..=count)
            .map(|n| {
                let speaker = if n % 2 == 0 { "claude" } else { "user" };
                turn(
                    n * 2,
                    speaker,
                    &format!("発言{n} {}", "あ".repeat(bytes_each / 3)),
                )
            })
            .collect()
    }

    #[test]
    fn the_limits_are_clamped_to_the_allowed_range() {
        assert_eq!(HandoffLimits::default().max_tokens, 16_000);
        assert_eq!(HandoffLimits::with_max_tokens(10).max_tokens, 1_024);
        assert_eq!(HandoffLimits::with_max_tokens(1_000_000).max_tokens, 64_000);
        assert_eq!(HandoffLimits::with_max_tokens(1_000_000).max_bytes, 64_000);
    }

    #[test]
    fn a_short_conversation_is_carried_whole_in_order_with_speaker_tags() {
        let packet = build_handoff(
            &input(vec![
                turn(2, "user", "設定画面を作ってください"),
                turn(3, "claude", "骨格を作りました"),
                turn(5, "coordinator", "保存は後回しで"),
                turn(6, "codex", "了解しました"),
                turn(7, "agy", "確認しました"),
            ]),
            HandoffLimits::default(),
        );
        assert!(packet.text.starts_with(PACKET_HEADING));
        let positions: Vec<usize> = [
            "## 1. 概要と作業の文脈",
            "## 2. 作業場所の状態",
            "## 3. 回答待ちと決定",
            "## 4. 直近の会話",
            "[User] 設定画面を作ってください",
            "[Claude] 骨格を作りました",
            "[Coordinator] 保存は後回しで",
            "[Codex] 了解しました",
            "[Agy] 確認しました",
            "## 5. 主なツールの足跡",
            "## 6. 省いた範囲",
        ]
        .iter()
        .map(|needle| {
            packet
                .text
                .find(needle)
                .unwrap_or_else(|| panic!("無い: {needle}"))
        })
        .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "節と発言の順序"
        );
        assert_eq!(packet.omitted, None);
        assert!(packet.text.contains("省いた会話はありません"));
        assert!(!packet.text.contains("acz read"));
        assert_eq!((packet.included_turns, packet.total_turns), (5, 5));
        assert!(packet.text.contains("- ブランチ: work/w-1"));
    }

    #[test]
    fn the_default_cap_is_sixteen_thousand_tokens() {
        let packet = build_handoff(
            &input(long_conversation(400, 600)),
            HandoffLimits::default(),
        );
        assert!(
            packet.estimated_tokens <= 16_000,
            "{}",
            packet.estimated_tokens
        );
        assert!(packet.bytes <= 16_000);
        // 上限の近くまで使い、余らせすぎない。
        assert!(packet.bytes > 14_000, "{}", packet.bytes);
        assert!(packet.included_turns < packet.total_turns);
    }

    #[test]
    fn the_byte_cap_holds_even_at_the_largest_token_setting() {
        let limits = HandoffLimits::with_max_tokens(MAX_MAX_TOKENS);
        let packet = build_handoff(&input(long_conversation(600, 900)), limits);
        assert!(packet.bytes <= 64_000, "{}", packet.bytes);
        assert!(packet.estimated_tokens <= 64_000);
        assert!(packet.bytes > 60_000, "{}", packet.bytes);
    }

    #[test]
    fn the_smallest_setting_still_keeps_the_required_sections() {
        let limits = HandoffLimits::with_max_tokens(MIN_MAX_TOKENS);
        let mut material = input(long_conversation(50, 300));
        material.open_items = vec!["問い: 保存先の決め方".into()];
        let packet = build_handoff(&material, limits);
        assert!(packet.bytes <= 1_024, "{}", packet.bytes);
        for required in [
            "## 1. 概要と作業の文脈",
            "## 3. 回答待ちと決定",
            "## 6. 省いた範囲",
        ] {
            assert!(packet.text.contains(required), "必須の節が無い: {required}");
        }
        assert!(packet.text.contains("問い: 保存先の決め方"));
    }

    #[test]
    fn older_turns_are_dropped_first_and_the_range_is_pointed_to() {
        let turns = long_conversation(200, 600);
        let newest = turns.last().unwrap().clone();
        let packet = build_handoff(&input(turns.clone()), HandoffLimits::default());

        // 新しい発言は残り、古い発言から落ちる。
        assert!(packet.text.contains(&format!("発言{}", turns.len())));
        assert!(!packet.text.contains("発言1 "));
        let first_kept = turns.len() - packet.included_turns;
        assert!(packet.text.contains(&format!("発言{} ", first_kept + 1)));
        assert!(!packet.text.contains(&format!("発言{} ", first_kept)));

        // 省いた範囲は、スレッドの最初から、載せた最初の発言の手前まで。
        let (from, to) = packet.omitted.expect("省いた範囲");
        assert_eq!(from, 1);
        assert_eq!(to, turns[first_kept].seq - 1);
        assert!(packet.text.contains(&format!("seq {from}..{to} omitted")));
        assert!(
            packet
                .text
                .contains(&format!("acz read --from-seq {from} --to-seq {to}"))
        );
        assert!(newest.seq > to);
    }

    #[test]
    fn sections_before_the_conversation_keep_their_place_when_they_are_large() {
        let mut material = input(long_conversation(100, 600));
        material.git_status = (0..2000).map(|n| format!(" M src/file_{n}.rs\n")).collect();
        material.changed_files = (0..2000).map(|n| format!("src/file_{n}.rs")).collect();
        let packet = build_handoff(&material, HandoffLimits::default());
        assert!(packet.bytes <= 16_000);
        // 大きな節は自分の取り分で切られ、会話の取り分を食いつぶさない。
        assert!(packet.text.contains("…（以下省略）"));
        assert!(packet.included_turns >= 5, "{}", packet.included_turns);
        assert!(packet.text.contains("## 6. 省いた範囲"));
    }

    #[test]
    fn one_huge_newest_turn_is_cut_rather_than_dropped() {
        let packet = build_handoff(
            &input(vec![
                turn(2, "user", "古い発言"),
                turn(4, "claude", &"長".repeat(40_000)),
            ]),
            HandoffLimits::default(),
        );
        assert!(packet.bytes <= 16_000);
        assert_eq!(packet.included_turns, 1);
        assert!(packet.text.contains("[Claude] 長長長"));
        assert_eq!(packet.omitted, Some((1, 3)));
    }

    #[test]
    fn attachments_count_against_the_token_cap() {
        let mut turns = long_conversation(6, 600);
        turns[4].attachments = vec![AttachmentKind::Image];
        turns[5].attachments = vec![AttachmentKind::Other];
        let packet = build_handoff(&input(turns), HandoffLimits::default());
        // 画像 8,192 と添付 4,096 を数えると、文章に残るのは少しだけ。
        assert!(
            packet.estimated_tokens <= 16_000,
            "{}",
            packet.estimated_tokens
        );
        assert!(packet.estimated_tokens >= 8_192 + 4_096);
        assert!(packet.text.contains("添付 1 件は引き継ぎません"));
        assert!(packet.included_turns < 6);
    }

    #[test]
    fn secrets_are_masked_and_only_the_tail_of_test_output_is_kept() {
        let mut material = input(vec![turn(
            2,
            "user",
            "鍵は sk-abcdefghijklmnop で、API_KEY=supersecretvalue と Authorization: Bearer abc.def.ghi です",
        )]);
        material.test_output = Some((1..=100).map(|n| format!("line {n}\n")).collect());
        material.failed_commands = vec!["cargo test --workspace".into()];
        let packet = build_handoff(&material, HandoffLimits::default());

        for secret in ["sk-abcdefghijklmnop", "supersecretvalue", "abc.def.ghi"] {
            assert!(!packet.text.contains(secret), "伏せるはず: {secret}");
        }
        assert!(packet.text.contains("API_KEY=[伏せた値]"));
        assert!(packet.text.contains("line 100") && packet.text.contains("line 71"));
        assert!(!packet.text.contains("line 70\n"), "末尾 30 行だけ");
        assert!(packet.text.contains("- cargo test --workspace"));
    }

    #[test]
    fn a_packet_for_the_same_provider_says_it_is_a_new_session() {
        let mut material = input(vec![turn(2, "user", "続きです")]);
        material.to_provider = "claude".into();
        let packet = build_handoff(&material, HandoffLimits::default());
        assert!(packet.text.starts_with(PACKET_HEADING));
        assert!(
            packet
                .text
                .contains("新しいセッションで、これまでの作業の続きから始めます")
        );
        assert!(!packet.text.contains("claude から claude へ"));
        assert!(packet.text.contains("[User] 続きです"));
    }

    #[test]
    fn the_same_material_always_gives_the_same_packet() {
        let material = input(long_conversation(120, 500));
        assert_eq!(
            build_handoff(&material, HandoffLimits::default()),
            build_handoff(&material, HandoffLimits::default())
        );
    }

    #[test]
    fn a_delta_carries_only_what_happened_since() {
        let material = input(vec![
            turn(2, "user", "最初の依頼"),
            turn(3, "claude", "着手しました"),
            turn(8, "user", "続きをお願いします"),
            turn(9, "codex", "保存をつなぎました"),
        ]);
        let mut material = material;
        material.from_provider = "codex".into();
        material.to_provider = "claude".into();
        let packet = build_delta(&material, 5, HandoffLimits::default());
        assert!(
            packet
                .text
                .starts_with(&format!("{PACKET_HEADING}（差分）"))
        );
        assert!(packet.text.contains("[User] 続きをお願いします"));
        assert!(packet.text.contains("[Codex] 保存をつなぎました"));
        assert!(!packet.text.contains("最初の依頼") && !packet.text.contains("着手しました"));
        assert!(packet.text.contains("src/lib.rs | 2 +-"));
        // 差分には、作業場所の一覧や足跡の節を載せない。
        assert!(!packet.text.contains("## 2. 作業場所の状態"));
        assert_eq!((packet.included_turns, packet.total_turns), (2, 2));
        assert_eq!(packet.omitted, None);

        let empty = build_delta(&material, 100, HandoffLimits::default());
        assert!(empty.text.contains("離れていた間の発言はありません"));
    }

    #[test]
    fn a_long_delta_is_capped_and_points_to_what_it_left_out() {
        let material = input(long_conversation(400, 600));
        let packet = build_delta(&material, 0, HandoffLimits::default());
        assert!(packet.bytes <= 16_000);
        let (from, to) = packet.omitted.expect("省いた範囲");
        assert_eq!(from, 1);
        assert!(
            packet
                .text
                .contains(&format!("acz read --from-seq {from} --to-seq {to}"))
        );
    }
}
