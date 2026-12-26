//! 「守ること」（7章、8章）。共通の指示、役割の指示、使える操作の案内を、部分ごとに組み立てる。
//!
//! 会話を開くときに、全部をプロバイダの指示欄に入れる（[`field`]）。指示欄は会話の途中で替わらないので、変わった
//! 部分は、次の入力に添える（[`changed`]、[`words`]）。圧縮の後に渡し直すものも、[`parts`] で分かる。

use std::collections::BTreeMap;
use std::path::Path;

use acz_rules::{Permissions, Permit};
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
    /// Profileの権限。許されない操作は、案内しない
    pub permissions: &'a Permissions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub name: &'static str,
    pub title: &'static str,
    /// 元の版。案内にはない。
    pub version: Option<i64>,
    /// 作業場所の指示が、どこのものか。元の作業場所のことがある。
    pub from: Option<String>,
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
        from: now.local.workspace.clone().filter(|_| name == "workspace"),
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
        permissions,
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
    ];
    all.extend(dealings(permissions, connected.contains(&"wmh")));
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

/// `acz` の、ほかの会話と利用者を相手にする操作。いつ使うかを一行ずつ書く。使い方は、各操作の `--help`
fn dealings(permissions: &Permissions, wmh: bool) -> Vec<String> {
    let may = |act| permissions.iter().any(|(one, _)| one == act);
    let start = may(Permit::Start);
    let (ask, tell) = (may(Permit::Instruct), may(Permit::Contact));
    let decision = match wmh {
        true => "記録に残す決定は、`wmh` で尋ねる。",
        false => "",
    };
    let lines = [
        (
            true,
            "ほかの会話と利用者には、`acz` で伝える（使い方は `--help`）。返事や答えを待つ操作はない。\
             送ったら応答を終える。次の入力で届く。"
                .to_string(),
        ),
        (true, "`acz thread status`：相手の番号と様子を知りたいとき。".into()),
        (start, "`acz thread start`：仕事を、新しい会話に任せるとき。".into()),
        (
            may(Permit::Stop),
            "`acz thread stop`：その会話に、仕事を続けさせてはいけないとき。".into(),
        ),
        (
            ask,
            match wmh {
                true => "`acz send --kind request`：今ある会話に、仕事を頼むとき。WMHのTaskがあれば `--task` で付ける。",
                false => "`acz send --kind request`：今ある会話に、仕事を頼むとき。",
            }
            .into(),
        ),
        (
            tell,
            "`acz send --kind question・notice`：ほかの会話に聞く、伝えるとき。".into(),
        ),
        (
            true,
            "`acz reply`：依頼か質問が届いたとき。返さないと、相手は待ち続ける。".into(),
        ),
        (
            start || ask || tell,
            "`acz withdraw`：送ったものが、要らなくなったとき。".into(),
        ),
        (
            true,
            "`acz workspace create`：変更を、今の作業場所と分けたいとき。新しいブランチのworktreeを作る。".into(),
        ),
        (
            true,
            "`acz workspace use`：作った作業場所に移るか、前の場所へ戻るとき。次の応答から替わる。".into(),
        ),
        (
            true,
            format!("`acz ask`：進めるのに、利用者の判断が要るとき。{decision}"),
        ),
        (
            true,
            "`acz notify`：答えは要らず、利用者に気付いてほしいとき。".into(),
        ),
        (
            true,
            "`acz note`：目的、決まったこと、未決、次の一手が変わったとき。まず `show`。".into(),
        ),
        (
            true,
            "`acz now`：圧縮で分からなくなったとき、今の仕事（Task、現在地、知識）を取り直す。".into(),
        ),
    ];
    let allowed = lines.into_iter().filter(|(may, _)| *may);
    allowed.map(|(_, line)| format!("- {line}")).collect()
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
        let opened = (&told.profile, told.shared, told.local.clone());
        let same = (
            &Some((now.profile.id.clone(), now.profile.version)),
            version(&now.shared),
            now.local.origin(),
        );
        return if opened == same { vec![] } else { parts.into() };
    }
    let now: BTreeMap<&str, &Part> = parts.iter().map(|part| (part.name, part)).collect();
    let all = PARTS.into_iter().filter_map(|(name, title)| {
        let gone = || Part {
            name,
            title,
            version: None,
            from: None,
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
    let one = move |part: Part| {
        let version = part.version.map(|version| match part.from {
            Some(from) => format!("v{version}@acz:workspace/{from}"),
            None => format!("v{version}"),
        });
        GivenItem::rule(part.name, part.text, version, changed)
    };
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

    static NONE: std::sync::LazyLock<Permissions> = std::sync::LazyLock::new(Permissions::default);

    fn alone() -> Opened<'static> {
        Opened {
            provider: "claude",
            connected: &[],
            scratch: None,
            permissions: &NONE,
        }
    }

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
        let all = parts(&now(), alone());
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
                permissions: &NONE,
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
        let old = parts(&now, alone());
        assert_eq!(changed(&now, &old, &told(&old)), []);

        now.local = shared(1, "この場所の決まり");
        now.shared = shared(2, "");
        let new = parts(&now, alone());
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
        let all = parts(&now, alone());
        let mut opened = ToldRules {
            profile: Some(("p".into(), 3)),
            shared: Some(1),
            ..ToldRules::default()
        };
        assert_eq!(changed(&now, &all, &opened), []);
        opened.shared = None;
        assert_eq!(changed(&now, &all, &opened), all);
    }

    /// 許されない操作は、案内しない。待つ操作がないことは、いつも伝える。分量は1.5 KBまで
    #[test]
    fn only_allowed_operations_are_told_and_briefly() {
        use acz_rules::Range;
        let all: Permissions = [
            Permit::Start,
            Permit::Stop,
            Permit::Instruct,
            Permit::Contact,
        ]
        .into_iter()
        .map(|act| (act, Range::SameWorkspace))
        .collect();
        let limited = [
            "`acz thread start`",
            "`acz thread stop`",
            "`acz send --kind request`",
            "`acz send --kind question・notice`",
            "`acz withdraw`",
        ];
        let always = [
            "返事や答えを待つ操作はない",
            "`acz thread status`",
            "`acz reply`",
            "`acz workspace create`",
            "`acz workspace use`",
            "`acz ask`",
            "`acz notify`",
            "`acz note`",
            "`acz now`",
        ];
        let none = dealings(&Permissions::default(), false).join("\n");
        let most = dealings(&all, true).join("\n");
        for one in limited {
            assert!(!none.contains(one) && most.contains(one), "{one}");
        }
        for one in always {
            assert!(none.contains(one) && most.contains(one), "{one}");
        }
        assert!(!none.contains("`wmh`") && most.contains("`wmh` で尋ねる"));
        assert!(most.len() <= 1536, "{}バイト", most.len());

        let contact: Permissions = [(Permit::Contact, Range::Starter)].into_iter().collect();
        let some = dealings(&contact, false).join("\n");
        assert!(some.contains("question・notice") && some.contains("`acz withdraw`"));
        assert!(!some.contains("request") && !some.contains("`acz thread start`"));
    }
}
