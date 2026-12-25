//! 「守ること」（7章、8章）。共通の指示、役割の指示、使える操作の案内を、部分ごとに組み立てる。
//!
//! 会話を開くときに、全部をプロバイダの指示欄に入れる（[`field`]）。指示欄は会話の途中で替わらないので、変わった
//! 部分は、次の入力に添える（[`changed`]、[`words`]）。圧縮の後に渡し直すものも、[`parts`] で分かる。

use std::collections::BTreeMap;
use std::path::Path;

use acz_store::{GivenItem, ProfileRow, SharedRow, ToldRules};
use acz_tool_rules::SCRATCH_ENV;

/// 「守ること」の上限（バイト）。Profileで上書きできる。
pub const LIMIT: u64 = 8 * 1024;
/// Contextの方針で、「守ること」の上限を指す名前。
pub const LIMIT_NAME: &str = "rules";

/// 部分の名前と見出し。渡す順。
const PARTS: [(&str, &str); 4] = [
    ("shared", "全体の指示"),
    ("workspace", "この作業場所の指示"),
    ("role", "役割"),
    ("operations", "使える操作"),
];

/// 会話を決めずに見るときの、一時フォルダの場所の代わり。
const NO_TALK: &str = "<会話ごとの場所>";

/// 組み立てに使う、今の設定。
pub struct Now {
    pub shared: SharedRow,
    pub local: SharedRow,
    pub profile: ProfileRow,
}

/// 会話の開き方のうち、「使える操作」の案内に関わるもの。
#[derive(Clone, Copy)]
pub struct Opened<'a> {
    pub provider: &'a str,
    pub connected: &'a [&'a str],
    /// 会話の一時フォルダ。会話を決めずに分量を見るときは `None`
    pub scratch: Option<&'a Path>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub name: &'static str,
    pub title: &'static str,
    /// 元の版。案内にはない。
    pub version: Option<i64>,
    /// 見出しを含む、渡す文。
    pub text: String,
}

fn headed(title: &str, body: &str) -> String {
    format!("## 守ること：{title}\n\n{body}")
}

/// 空の部分は入らない。
pub fn parts(now: &Now, opened: Opened<'_>) -> Vec<Part> {
    let content = &now.profile.content;
    let kbp = opened
        .connected
        .contains(&"kbp")
        .then_some(&content.with_kbp);
    let role = [Some(&content.instructions), kbp].into_iter().flatten();
    let role: Vec<&str> = role.map(|text| text.trim()).collect();
    let version = |row: &SharedRow| (row.version > 0).then_some(row.version);
    let bodies = [
        (now.shared.text.clone(), version(&now.shared)),
        (now.local.text.clone(), version(&now.local)),
        (role.join("\n\n"), Some(now.profile.version)),
        (operations(opened), None),
    ];
    let all = PARTS.into_iter().zip(bodies);
    let all = all.filter(|(_, (body, _))| !body.trim().is_empty());
    all.map(|((name, title), (body, version))| Part {
        name,
        title,
        version,
        text: headed(title, body.trim()),
    })
    .collect()
}

/// 使える操作の案内。一行が一つの案内。まだない操作は書かない。`acz` の操作を作ったら、ここに足す。
fn operations(opened: Opened<'_>) -> String {
    let Opened {
        provider,
        connected,
        scratch,
    } = opened;
    // ファイルを書く道具は環境変数を読めないので、場所そのものも伝える
    let scratch = scratch.map_or(NO_TALK.into(), |at| at.to_string_lossy());
    let mut all = vec![
        format!(
            "- 一時ファイル（使い捨てのスクリプト、確認用のデータなど）は、この会話だけのフォルダ `{scratch}` に置く。\
             環境変数 `{SCRATCH_ENV}` でも指せる。作業フォルダの外だが、読み書きと削除をしてよい。中身は、CLIを\
             開き直しても残る。"
        ),
        "- `git push` は、ACZが受けて調べ、利用者に確かめる。「確認を求めた」と断られたら、もう一度行わない。\
         許されればACZが送り、結果を後の入力で知らせる。"
            .into(),
        "- `acz now` で、今の仕事（Task、現在地、当てはまる知識）を取り直せる。会話が圧縮されて、分からなくなったときに使う。"
            .into(),
    ];
    let named = |names: &[&str]| {
        let names: Vec<_> = names.iter().map(|name| format!("`{name}`")).collect();
        names.join("、")
    };
    let away: Vec<&str> = ["wmh", "kbp"]
        .into_iter()
        .filter(|name| !connected.contains(name))
        .collect();
    if !away.is_empty() {
        all.push(format!(
            "- {} は、つないでいないので使えない。",
            named(&away)
        ));
    }
    if provider == "codex" {
        let ours: Vec<&str> = ["acz"].iter().chain(connected).copied().collect();
        all.push(format!(
            "- {} は、囲いの中では失敗する。初めから、囲いの外で実行するよう求める。ほかのコマンドと一緒にしない。",
            named(&ours)
        ));
    }
    all.join("\n")
}

/// 指示欄に入れる文。
pub fn field(parts: &[Part]) -> Option<String> {
    let all: Vec<&str> = parts.iter().map(|part| part.text.as_str()).collect();
    (!all.is_empty()).then(|| all.join("\n\n"))
}

/// 伝えてあるものと違う部分。なくなった部分は、なくなったことを書いた文にする。
pub fn changed(now: &Now, parts: &[Part], told: &ToldRules) -> Vec<Part> {
    // 会話を開いただけで、まだ何も送っていない。開いたときの版が同じなら、伝わっている
    if told.parts.is_empty() {
        let version = |row: &SharedRow| (row.version > 0).then_some(row.version);
        let opened = (&told.profile, told.shared, told.local);
        let same = (
            &Some((now.profile.id.clone(), now.profile.version)),
            version(&now.shared),
            version(&now.local),
        );
        return if opened == same { vec![] } else { parts.into() };
    }
    let now: BTreeMap<&str, &Part> = parts.iter().map(|part| (part.name, part)).collect();
    let all = PARTS.into_iter().filter_map(|(name, title)| {
        let gone = || Part {
            name,
            title,
            version: None,
            text: headed(
                title,
                "（なくなった。前に渡したものは、もう守らなくてよい）",
            ),
        };
        let part = now.get(name).map_or_else(gone, |part| (*part).clone());
        let had = told.parts.get(name).cloned();
        (part.text != had.unwrap_or_else(|| gone().text)).then_some(part)
    });
    all.collect()
}

/// 変わった部分を、入力の前に添える文にする。
pub fn words(changed: &[Part]) -> Option<String> {
    let body = field(changed)?;
    Some(format!(
        "[ACZからの知らせ。利用者の文ではない]\n守ることが変わった。次の見出しのものは、前に渡した同じ見出しのもの\
         に替わる。ほかは変わらない。\n\n{body}\n[知らせの終わり]"
    ))
}

/// 渡したものの一覧に残す行。
pub fn given(parts: Vec<Part>, changed: bool) -> impl Iterator<Item = GivenItem> {
    let one = move |part: Part| GivenItem::rule(part.name, part.text, part.version, changed);
    parts.into_iter().map(one)
}

#[cfg(test)]
mod tests {
    use acz_store::ProfileContent;

    use super::*;

    fn shared(version: i64, text: &str) -> SharedRow {
        SharedRow {
            workspace: None,
            version,
            text: text.into(),
            at: None,
            seen: String::new(),
        }
    }

    fn now() -> Now {
        Now {
            shared: shared(1, "全体の決まり"),
            local: shared(0, ""),
            profile: ProfileRow {
                id: "p".into(),
                name: "実装担当".into(),
                rev: 1,
                version: 3,
                at: String::new(),
                archived: false,
                content: ProfileContent {
                    instructions: "作る".into(),
                    with_kbp: "探す".into(),
                    ..ProfileContent::default()
                },
            },
        }
    }

    const ALONE: Opened<'static> = Opened {
        provider: "claude",
        connected: &[],
        scratch: None,
    };

    fn told(parts: &[Part]) -> ToldRules {
        let parts = parts.iter();
        ToldRules {
            parts: parts.map(|p| (p.name.into(), p.text.clone())).collect(),
            ..ToldRules::default()
        }
    }

    fn names(parts: &[Part]) -> Vec<&str> {
        parts.iter().map(|part| part.name).collect()
    }

    #[test]
    fn the_parts_come_in_order_without_the_empty_ones() {
        let all = parts(&now(), ALONE);
        assert_eq!(names(&all), ["shared", "role", "operations"]);
        assert_eq!(all[0].version, Some(1));
        assert_eq!(all[1].version, Some(3));
        assert_eq!(all[2].version, None);
        let field = field(&all).unwrap();
        assert!(field.starts_with(
            "## 守ること：全体の指示\n\n全体の決まり\n\n## 守ること：役割\n\n作る\n\n"
        ));
    }

    /// KBPの手順は、つないでいるときだけ渡す。つないでいないものは、使えないと伝える
    #[test]
    fn what_is_connected_decides_what_is_told() {
        let of = |provider, connected: &[&str]| {
            let opened = Opened {
                provider,
                connected,
                scratch: None,
            };
            field(&parts(&now(), opened)).unwrap()
        };
        let alone = of("claude", &[]);
        assert!(!alone.contains("探す") && alone.contains("`wmh`、`kbp` は、つないでいない"));
        let wmh = of("claude", &["wmh"]);
        assert!(!wmh.contains("探す") && wmh.contains("- `kbp` は、つないでいない"));
        let both = of("claude", &["wmh", "kbp"]);
        assert!(both.contains("作る\n\n探す") && !both.contains("つないでいない"));
        assert!(!both.contains("囲い"));
        assert!(of("codex", &["kbp"]).contains("- `acz`、`kbp` は、囲いの中では失敗する"));
    }

    #[test]
    fn only_what_changed_is_told_again() {
        let mut now = now();
        let old = parts(&now, ALONE);
        assert_eq!(changed(&now, &old, &told(&old)), []);

        now.local = shared(1, "この場所の決まり");
        now.shared = shared(2, "");
        let new = parts(&now, ALONE);
        let all = changed(&now, &new, &told(&old));
        assert_eq!(names(&all), ["shared", "workspace"]);
        assert!(all[0].text.contains("なくなった"));
        let words = words(&all).unwrap();
        assert!(words.contains("この場所の決まり") && !words.contains("作る"));
        // なくなったと伝えた後は、もう伝えない
        let mut after = told(&old);
        let news = all.iter().map(|p| (p.name.to_string(), p.text.clone()));
        after.parts.extend(news);
        assert_eq!(changed(&now, &new, &after), []);
        assert_eq!(super::words(&[]), None);
    }

    /// 開いただけで、まだ送っていない会話。開いたときの版と違えば、全部を伝える
    #[test]
    fn an_opened_talk_knows_the_versions_it_was_opened_with() {
        let now = now();
        let all = parts(&now, ALONE);
        let mut opened = ToldRules {
            profile: Some(("p".into(), 3)),
            shared: Some(1),
            ..ToldRules::default()
        };
        assert_eq!(changed(&now, &all, &opened), []);
        opened.shared = None;
        assert_eq!(changed(&now, &all, &opened), all);
    }
}
