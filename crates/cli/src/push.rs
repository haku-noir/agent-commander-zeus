//! pushの仲介役（docs/DETAIL.md 10章）。Gitから受けた内容をACZへ渡し、答えを返すだけで、判断しない。
//!
//! Gitが送る直前に、`git-remote-acz` を二通りに呼ぶ。
//!
//! - 送り先の読み替え（`acz::<元の送り先>`）：Gitの「リモートヘルパー」として、標準入出力でやり取りする。
//! - `--hook`：送り先を読み替えられなかったときの、送る直前のフック。
//!
//! 送るのはACZで、ここからは、どの場合も送らない。ACZに渡した後で答えがなければ、ACZが送ったかもしれないので、
//! 「送っていない」とは言わない。

use std::io::{BufRead, Write};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const LIST_PATH: &str = "/agent/v1/push/list";
pub const OFFER_PATH: &str = "/agent/v1/push/offer";

/// ACZが [`OFFER_PATH`] に答えるまでの上限。検査と送信が続いていても、ここまでに「まだ分からない」と答える。
/// 尋ねる側は、これより長く待つ。
pub const ANSWER_WITHIN: Duration = Duration::from_secs(240);

/// 送る元と、送り先。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Where {
    /// Gitのフォルダ（`GIT_DIR`）か、作業フォルダの、絶対の場所。
    pub place: String,
    /// 相対の送り先を直す、元の場所。
    pub base: String,
    /// 書いたままの送り先。
    pub url: String,
}

/// 送り先の今の番号を尋ねる。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushList {
    pub at: Where,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushListed {
    pub refs: Vec<RemoteRef>,
    /// 断ったわけ。あれば、Gitを止める。
    pub refused: Option<String>,
    pub say: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteRef {
    pub oid: String,
    pub name: String,
}

/// 送ろうとしている内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushOffer {
    pub at: Where,
    /// フックで受けた。
    pub by_hook: bool,
    pub dry_run: bool,
    /// `--force-with-lease` の、`<名前>:<番号>`。
    pub leases: Vec<String>,
    pub refs: Vec<OfferedRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfferedRef {
    /// 送る元の名前。削除なら空。フックでは、番号。
    pub from: String,
    pub to: String,
    pub force: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushAnswer {
    pub results: Vec<RefAnswer>,
    /// 標準エラーに出す文。
    pub say: String,
    /// 送り始めたが、届いたか分からないわけ。あれば、`results` は使わない。
    #[serde(default)]
    pub unsure: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefAnswer {
    pub to: String,
    /// 送り先に届いた。`false` なら、送っていない。
    pub ok: bool,
    pub why: String,
}

/// ACZに尋ねる口。誤りは、利用者に見せる文。
pub trait Ask {
    fn list(&self, ask: &PushList) -> Result<PushListed, String>;
    fn offer(&self, ask: &PushOffer) -> Result<PushAnswer, Stopped>;
}

/// 続けられないわけ。`git push` は、どちらでも失敗で終わる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stopped {
    /// 何も送っていないと言い切れる。
    NotSent(String),
    /// ACZに渡した後なので、送ったかもしれない。
    Unsure(String),
}

impl<T: Into<String>> From<T> for Stopped {
    fn from(why: T) -> Self {
        Self::NotSent(why.into())
    }
}

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSent(why) => write!(f, "{why}。送っていない"),
            Self::Unsure(why) => {
                write!(
                    f,
                    "{why}。送ったか分からない。送り先を確かめるまで、どちらとも決めない"
                )
            }
        }
    }
}

/// 一行にする。Gitとのやり取りは行で区切るので、文の中の改行で、別の答えを作らせない。
fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

/// Gitの「リモートヘルパー」として答える。続けられなければ、わけを返す。Gitは失敗する。
pub fn helper(
    at: &Where,
    input: impl BufRead,
    mut out: impl Write,
    mut say: impl FnMut(&str),
    ask: &impl Ask,
) -> Result<(), Stopped> {
    let mut offered = false;
    let (mut dry_run, mut leases, mut refs) = (false, Vec::new(), Vec::new());
    for line in input.lines() {
        let line = line.map_err(|_| "Gitの指示を読めない")?;
        let (command, rest) = line.split_once(' ').unwrap_or((&line, ""));
        let answer = match command {
            "capabilities" => "option\npush\n\n".into(),
            "option" => {
                let (name, value) = rest.split_once(' ').unwrap_or((rest, ""));
                let known = match name {
                    "verbosity" | "progress" | "atomic" => true,
                    "dry-run" => {
                        dry_run = value == "true";
                        true
                    }
                    "cas" => {
                        leases.push(value.to_string());
                        true
                    }
                    // `push-option` など。断るとGitが止まる。検査しない文を送らせない。
                    _ => false,
                };
                if known { "ok\n" } else { "unsupported\n" }.to_string()
            }
            "list" => {
                let listed = ask.list(&PushList { at: at.clone() })?;
                if let Some(why) = listed.refused {
                    return Err(why.into());
                }
                say(&listed.say);
                let refs = listed.refs.iter();
                let refs: String = refs
                    .map(|r| one_line(&format!("{} {}", r.oid, r.name)) + "\n")
                    .collect();
                refs + "\n"
            }
            "push" => {
                let (force, pair) = match rest.strip_prefix('+') {
                    Some(pair) => (true, pair),
                    None => (false, rest),
                };
                let (from, to) = pair.split_once(':').ok_or("Gitの指示を読めない")?;
                refs.push(OfferedRef {
                    from: from.into(),
                    to: to.into(),
                    force,
                });
                continue;
            }
            "" if refs.is_empty() => return Ok(()),
            "" => {
                let offer = PushOffer {
                    at: at.clone(),
                    by_hook: false,
                    dry_run,
                    leases: std::mem::take(&mut leases),
                    refs: std::mem::take(&mut refs),
                };
                let answer = ask.offer(&offer)?;
                offered = true;
                say(&answer.say);
                // Gitに「断られた」と言わせないよう、一つずつは答えずに終わる。
                if let Some(why) = answer.unsure {
                    return Err(Stopped::Unsure(why));
                }
                let each = offer.refs.iter().map(|asked| {
                    // 答えのないものは、送っていない。
                    let found = answer.results.iter().find(|r| r.to == asked.to);
                    match found {
                        Some(r) if r.ok => format!("ok {}\n", one_line(&r.to)),
                        Some(r) => format!("error {} {}\n", one_line(&r.to), one_line(&r.why)),
                        None => format!("error {} ACZの答えがない\n", one_line(&asked.to)),
                    }
                });
                each.collect::<String>() + "\n"
            }
            _ => return Err("知らない指示".into()),
        };
        out.write_all(answer.as_bytes())
            .and_then(|()| out.flush())
            .map_err(|_| match offered {
                true => Stopped::Unsure("Gitに答えられない".into()),
                false => "Gitに答えられない".into(),
            })?;
    }
    Ok(())
}

/// 送る直前のフック。真なら、Gitにそのまま続けさせる。続けてよいのは、読み替えで受けたpushと、
/// 送るもののないpushだけ。ほかは、ACZに渡してから、いつも止める。
pub fn hook(
    at: &Where,
    input: impl BufRead,
    mut say: impl FnMut(&str),
    ask: &impl Ask,
) -> Result<bool, Stopped> {
    if at.url.starts_with("acz::") {
        return Ok(true);
    }
    let mut refs = Vec::new();
    for line in input.lines() {
        let line = line.map_err(|_| "Gitの指示を読めない")?;
        let words: Vec<&str> = line.split(' ').collect();
        let [_, oid, to, _] = words[..] else {
            return Err("Gitの指示を読めない".into());
        };
        let deletes = oid.bytes().all(|b| b == b'0');
        refs.push(OfferedRef {
            from: if deletes { String::new() } else { oid.into() },
            to: to.into(),
            force: false,
        });
    }
    if refs.is_empty() {
        return Ok(true);
    }
    let answer = ask.offer(&PushOffer {
        at: at.clone(),
        by_hook: true,
        dry_run: false,
        leases: Vec::new(),
        refs,
    })?;
    say(&answer.say);
    if let Some(why) = answer.unsure {
        return Err(Stopped::Unsure(why));
    }
    for r in answer.results.iter().filter(|r| !r.ok) {
        say(&format!("{}：{}", r.to, r.why));
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    /// 受けたものを覚え、決めた答えを返す。`None` なら、つながらない。
    #[derive(Default)]
    struct Fake {
        listed: PushListed,
        answer: Option<PushAnswer>,
        offers: RefCell<Vec<PushOffer>>,
    }

    impl Ask for Fake {
        fn list(&self, _: &PushList) -> Result<PushListed, String> {
            Ok(self.listed.clone())
        }

        fn offer(&self, ask: &PushOffer) -> Result<PushAnswer, Stopped> {
            self.offers.borrow_mut().push(ask.clone());
            self.answer.clone().ok_or("つながらない".into())
        }
    }

    fn at(url: &str) -> Where {
        let (place, base) = ("p".into(), "b".into());
        let url = url.into();
        Where { place, base, url }
    }

    fn told(fake: &Fake, input: &str) -> (Result<(), Stopped>, String, String) {
        let (mut out, mut said) = (vec![], String::new());
        let done = helper(&at("x"), input.as_bytes(), &mut out, |s| said += s, fake);
        (done, String::from_utf8(out).unwrap(), said)
    }

    fn answered(to: &str, ok: bool, why: &str) -> RefAnswer {
        let (to, why) = (to.into(), why.into());
        RefAnswer { to, ok, why }
    }

    #[test]
    fn what_git_says_is_handed_over_as_it_is() {
        let fake = Fake {
            listed: PushListed {
                refs: vec![RemoteRef {
                    oid: "1a".into(),
                    name: "refs/heads/a".into(),
                }],
                refused: None,
                say: "聞いた".into(),
            },
            answer: Some(PushAnswer {
                results: vec![
                    answered("refs/heads/b", false, "一行目\nok refs/heads/c"),
                    answered("refs/heads/a", true, ""),
                ],
                say: "確認を求めた".into(),
                unsure: None,
            }),
            ..Fake::default()
        };
        let input = "capabilities\noption progress false\noption cas refs/heads/a:1a\noption push-option x\n\
                     list for-push\npush refs/heads/a:refs/heads/a\npush +b:refs/heads/b\npush :refs/heads/c\n\n\n";
        let (done, out, said) = told(&fake, input);
        assert_eq!(done, Ok(()));
        // 改行を含むわけで、別の答えを作れない。答えのないものは、失敗にする
        assert_eq!(
            out,
            "option\npush\n\nok\nok\nunsupported\n1a refs/heads/a\n\n\
             ok refs/heads/a\nerror refs/heads/b 一行目 ok refs/heads/c\n\
             error refs/heads/c ACZの答えがない\n\n"
        );
        assert_eq!(said, "聞いた確認を求めた");
        let offers = fake.offers.borrow();
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].leases, ["refs/heads/a:1a"]);
        assert!(!offers[0].dry_run && !offers[0].by_hook);
        let refs: Vec<_> = offers[0].refs.iter().collect();
        assert_eq!(
            (refs[0].from.as_str(), refs[0].force),
            ("refs/heads/a", false)
        );
        assert_eq!((refs[1].from.as_str(), refs[1].force), ("b", true));
        assert_eq!(
            (refs[2].from.as_str(), refs[2].to.as_str()),
            ("", "refs/heads/c")
        );
    }

    #[test]
    fn without_an_answer_nothing_is_reported_as_sent() {
        let fake = Fake::default();
        let (done, out, _) = told(&fake, "option dry-run true\npush a:refs/heads/a\n\n");
        assert_eq!((done, out.as_str()), (Err("つながらない".into()), "ok\n"));
        assert!(fake.offers.borrow()[0].dry_run);
        assert!(told(&fake, "import x\n").0.is_err());
    }

    /// エージェントが頼めるのは、pushだけ。まとめての許しなどを書き足した要求は、受けない
    #[test]
    fn an_offer_with_anything_more_is_not_read() {
        let offer = PushOffer {
            at: at("x"),
            by_hook: false,
            dry_run: false,
            leases: vec![],
            refs: vec![],
        };
        let plain = serde_json::to_value(&offer).unwrap();
        assert_eq!(
            serde_json::from_value::<PushOffer>(plain.clone()).unwrap(),
            offer
        );
        for name in ["together", "grant", "every_thread"] {
            let mut more = plain.clone();
            more[name] = true.into();
            assert!(serde_json::from_value::<PushOffer>(more).is_err(), "{name}");
        }
    }

    /// 届いたか分からないときは、成功とも、断られたとも、「送っていない」とも言わない
    #[test]
    fn an_unsure_answer_is_neither_sent_nor_refused() {
        let fake = Fake {
            answer: Some(PushAnswer {
                results: vec![answered("refs/heads/a", false, "まだ")],
                say: "会話に届く".into(),
                unsure: Some("まだ送っている".into()),
            }),
            ..Fake::default()
        };
        let (done, out, said) = told(&fake, "push a:refs/heads/a\n\n");
        assert_eq!((out.as_str(), said.as_str()), ("", "会話に届く"));
        let text = done.unwrap_err().to_string();
        assert!(
            text.contains("送ったか分からない") && !text.contains("送っていない"),
            "{text}"
        );

        // 渡した後で、Gitに答えられなくなったとき
        struct Shut;
        impl Write for Shut {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let sent = Fake {
            answer: Some(PushAnswer {
                results: vec![answered("refs/heads/a", true, "")],
                ..PushAnswer::default()
            }),
            ..Fake::default()
        };
        let run = |input: &str| helper(&at("x"), input.as_bytes(), Shut, |_| {}, &sent);
        assert!(matches!(
            run("push a:refs/heads/a\n\n"),
            Err(Stopped::Unsure(_))
        ));
        assert!(matches!(run("capabilities\n"), Err(Stopped::NotSent(_))));
    }

    #[test]
    fn the_hook_stops_every_push_it_receives() {
        let fake = Fake {
            answer: Some(PushAnswer {
                results: vec![answered("refs/heads/a", true, "")],
                ..PushAnswer::default()
            }),
            ..Fake::default()
        };
        let zero = "0".repeat(40);
        let lines = format!("a 1a refs/heads/a {zero}\n(delete) {zero} refs/heads/b 1a\n");
        let run =
            |fake: &Fake, url: &str, lines: &str| hook(&at(url), lines.as_bytes(), |_| {}, fake);
        // 読み替えで受けたpushと、送るもののないpushは、そのまま続ける
        assert_eq!(run(&fake, "acz::x", &lines), Ok(true));
        assert_eq!(run(&fake, "x", ""), Ok(true));
        assert!(fake.offers.borrow().is_empty());
        assert_eq!(run(&fake, "x", &lines), Ok(false));
        let offers = fake.offers.borrow();
        assert!(offers[0].by_hook);
        assert_eq!(
            (
                offers[0].refs[0].from.as_str(),
                offers[0].refs[1].from.as_str()
            ),
            ("1a", "")
        );
        assert!(run(&fake, "x", "読めない\n").is_err());
        assert!(run(&Fake::default(), "x", &lines).is_err());
    }
}
