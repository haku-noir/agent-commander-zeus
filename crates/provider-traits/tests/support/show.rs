//! 試験で、合図の列を短い文字で見比べる。

use acz_provider_traits::link::{Item, Signal, Token};

/// こちらが付けた番号は `U<n>`、自分から始まった応答の番号は `S<n>`。
pub fn name(token: Token) -> String {
    match token.0 {
        n @ 0..100 => format!("U{n}"),
        n => format!("S{}", n - 100),
    }
}

fn names(tokens: &[Token]) -> String {
    let names: Vec<String> = tokens.iter().map(|t| name(*t)).collect();
    names.join("+")
}

pub fn show(signal: &Signal) -> String {
    let of = |token: &Option<Token>| token.map_or("-".into(), name);
    match signal {
        Signal::Opened { .. } => "opened".into(),
        Signal::Began { token } => format!("began {}", name(*token)),
        Signal::SelfBegan { token } => format!("self-began {}", name(*token)),
        Signal::Completed {
            read,
            unread,
            doubt,
            ..
        } => {
            let unread = match unread.is_empty() {
                true => String::new(),
                false => format!(" unread {}", names(unread)),
            };
            let doubt = doubt.as_ref().map_or("", |_| " doubt");
            format!("completed {}{unread}{doubt}", names(read))
        }
        Signal::Broken { token, why } => {
            let why = format!("{why:?}");
            let why: String = why.chars().take_while(|c| c.is_alphabetic()).collect();
            format!("broken {} {why}", name(*token))
        }
        Signal::Steer { token, answer } => format!("steer {} {answer:?}", name(*token)),
        Signal::Output {
            of: token,
            late,
            item,
        } => {
            let late = if *late { " late" } else { "" };
            let item = match item {
                Item::Text(text) => format!("text {text}"),
                Item::Nested { text, .. } => format!("nested {text}"),
                Item::ToolCall { name, .. } => format!("call {name}"),
                Item::ToolResult { permission, .. } => format!("result {permission:?}"),
                Item::Usage(_) => "usage".into(),
                Item::Context(_) => "context".into(),
            };
            format!("{}{late}: {item}", of(token))
        }
        Signal::Ask(ask) => format!("{}: ask {}", of(&ask.of), ask.tool),
        Signal::AskGone { .. } => "ask-gone".into(),
        Signal::Compaction { phase } => format!("compaction {phase:?}"),
        Signal::Background(left) => {
            let running = left.running.map_or("?".into(), |n| n.to_string());
            let booked = if left.booked { " booked" } else { "" };
            format!("background {running}{booked}")
        }
        Signal::Quota { .. } => "quota".into(),
        Signal::LimitMoved { until } => format!("limit-moved {until}"),
        Signal::Stray { .. } => "stray".into(),
        Signal::Unknown { kind, .. } => format!("unknown {kind}"),
        Signal::Warning { .. } => "warning".into(),
        Signal::Exited {
            last,
            silent,
            closed,
            ..
        } => {
            let silent = if *silent { " silent" } else { "" };
            let closed = if *closed { " closed" } else { "" };
            format!("exited {}{silent}{closed}", of(last))
        }
    }
}

/// 使用量、文脈の大きさ、裏に残っているものは、順番の見比べから外す。
pub fn steps(signals: &[Signal]) -> Vec<String> {
    let shown = signals.iter().map(show);
    shown
        .filter(|s| !s.ends_with(": usage") && !s.ends_with(": context"))
        .filter(|s| !s.starts_with("background "))
        .collect()
}
