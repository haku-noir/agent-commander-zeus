//! pushの検査の設定。作者欄で許すメールアドレス、尋ねてよいホスト、探す語。エージェントは、どれも呼べない。
//!
//! 探す語は、受けるだけで、返事にも誤りの文にも出さない（ACZ-33）。

use std::path::Path as Folder;

use acz_guard::{Finder, WordKind};
use acz_runner::Runner;
use acz_store::{Applied, ChangeError, CheckList, MOST_WORDS, NewWord, Operation, WordRow, Writer};
use acz_workspace_git::Destination;
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Done, number};
use crate::desk::changes::Change;
use crate::desk::http::{Body, Hub, Json, Quiet, Refused, Screen, blocking};
use crate::desk::talks::settled;

/// 探す語の代わりに出すもの。長さも、同じ語かどうかも、分からないようにする。
const VEIL: &str = "••••";
/// 探す語の一つの長さ。
const LONGEST_WORD: usize = 200;
/// メールアドレスと、ホストの長さ。
const LONGEST: usize = 254;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route(
            "/api/v1/allowed-addresses",
            get(addresses).post(add_address),
        )
        .route("/api/v1/allowed-addresses/remove", post(remove_address))
        .route("/api/v1/push-hosts", get(hosts).post(add_host))
        .route("/api/v1/push-hosts/remove", post(remove_host))
        .route("/api/v1/scan-words", get(words).post(add_words))
        .route("/api/v1/scan-words/{word}/remove", post(remove_word))
}

/// 保存し、画面に知らせる。二つ目に渡すのは、呼んだ人。
async fn save<E: Into<Refused> + Send + 'static>(
    screen: Screen,
    work: impl FnOnce(&mut Writer, &str) -> Result<Applied, E> + Send + 'static,
) -> Result<Done, Refused> {
    let work = move || {
        let caller = screen.caller();
        let save = |runner: &Runner| runner.save(|writer| work(writer, &caller));
        let done = settled(screen.desk.talks.ask(save))?;
        screen.desk.changes.tell(Change::Settings);
        Ok(done.into())
    };
    blocking(work).await?
}

// ── 許すメールアドレスと、尋ねてよいホスト ──

async fn list(screen: Screen, which: CheckList) -> Result<Vec<String>, Refused> {
    let read = move || screen.desk.read(|reader| reader.check_list(which));
    Ok(blocking(read).await??)
}

#[derive(Serialize)]
struct Added {
    #[serde(flatten)]
    done: Done,
    /// 一覧に置いた形。ホストは、二つになることがある
    added: Vec<String>,
}

async fn add(
    screen: Screen,
    operation: &str,
    which: CheckList,
    added: Vec<String>,
) -> Result<Json<Added>, Refused> {
    let id = number(operation, "操作")?;
    let new = added.clone();
    let work = move |writer: &mut Writer, caller: &str| {
        let operation = Operation {
            id,
            name: match which {
                CheckList::Addresses => "add_allowed_address",
                CheckList::Hosts => "add_push_host",
            },
            caller,
            input: &json!(new),
        };
        writer.add_to_checks(&operation, which, &new)
    };
    let done = save(screen, work).await?;
    Ok(Json(Added { done, added }))
}

async fn remove(
    screen: Screen,
    operation: &str,
    which: CheckList,
    old: String,
) -> Result<Json<Done>, Refused> {
    let id = number(operation, "操作")?;
    let work = move |writer: &mut Writer, caller: &str| {
        let operation = Operation {
            id,
            name: match which {
                CheckList::Addresses => "remove_allowed_address",
                CheckList::Hosts => "remove_push_host",
            },
            caller,
            input: &json!(old),
        };
        writer.remove_from_checks(&operation, which, &old)
    };
    Ok(Json(save(screen, work).await?))
}

#[derive(Serialize)]
struct Addresses {
    addresses: Vec<String>,
}

async fn addresses(screen: Screen) -> Result<Json<Addresses>, Refused> {
    let addresses = list(screen, CheckList::Addresses).await?;
    Ok(Json(Addresses { addresses }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OneAddress {
    operation: String,
    address: String,
}

/// 検査は大文字と小文字を分けないので、小文字にそろえる。
fn address(text: &str) -> Result<String, Refused> {
    let text = text.trim().to_lowercase();
    let odd = |c: char| c.is_whitespace() || c.is_control() || "<>,;:\"\\".contains(c);
    let whole = |(name, host): (&str, &str)| {
        let dots = host.starts_with('.') || host.ends_with('.') || host.contains("..");
        !name.is_empty() && !host.is_empty() && !host.contains('@') && !dots
    };
    if text.len() > LONGEST || text.contains(odd) || !text.split_once('@').is_some_and(whole) {
        let say = "メールアドレスは、`name@example.test` の形で、一つだけ書く";
        return Err(Refused::invalid(say));
    }
    Ok(text)
}

async fn add_address(screen: Screen, Body(ask): Body<OneAddress>) -> Result<Json<Added>, Refused> {
    let new = vec![address(&ask.address)?];
    add(screen, &ask.operation, CheckList::Addresses, new).await
}

async fn remove_address(
    screen: Screen,
    Body(ask): Body<OneAddress>,
) -> Result<Json<Done>, Refused> {
    let old = address(&ask.address)?;
    remove(screen, &ask.operation, CheckList::Addresses, old).await
}

#[derive(Serialize)]
struct Hosts {
    hosts: Vec<String>,
}

async fn hosts(screen: Screen) -> Result<Json<Hosts>, Refused> {
    let hosts = list(screen, CheckList::Hosts).await?;
    Ok(Json(Hosts { hosts }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OneHost {
    operation: String,
    host: String,
}

/// 検査で比べる形（[`Destination::host`]）にそろえる。名前だけなら、`https` と `ssh` の両方の読み方。
///
/// `https` では大文字と443が、`ssh` では22だけが省かれるので、二つになることがある。
fn host(text: &str) -> Result<Vec<String>, Refused> {
    let text = text.trim();
    let read = |url: &str| {
        let to = Destination::read(url, Folder::new("")).ok()?;
        to.host().map(String::from)
    };
    let found: Option<Vec<String>> = match text.split_once("://") {
        // ほかの書き方では、このPCの中の場所を調べに行くことがある
        Some((way, _)) if ["https", "ssh"].contains(&way.to_ascii_lowercase().as_str()) => {
            read(text).map(|host| vec![host])
        }
        Some(_) => None,
        None if text.contains(['/', '\\', '@']) => None,
        None => ["https", "ssh"]
            .iter()
            .map(|way| read(&format!("{way}://{text}")))
            .collect(),
    };
    let found = found.filter(|all| all.iter().all(|host| host.len() <= LONGEST));
    let mut found = found.ok_or_else(|| {
        Refused::invalid(
            "ホストは、`example.test` か `example.test:8443` のように名前とポートで書くか、\
             `https://` か `ssh://` で始まる送り先で書く",
        )
    })?;
    found.sort();
    found.dedup();
    Ok(found)
}

async fn add_host(screen: Screen, Body(ask): Body<OneHost>) -> Result<Json<Added>, Refused> {
    let new = host(&ask.host)?;
    add(screen, &ask.operation, CheckList::Hosts, new).await
}

/// 一覧に出した形で受ける。もう一方の読み方は残る。
async fn remove_host(screen: Screen, Body(ask): Body<OneHost>) -> Result<Json<Done>, Refused> {
    remove(screen, &ask.operation, CheckList::Hosts, ask.host).await
}

// ── 探す語 ──

#[derive(Serialize)]
struct Words {
    words: Vec<Veiled>,
    /// 合わせて、いくつまで足せるか
    most: usize,
}

#[derive(Serialize)]
struct Veiled {
    word: &'static str,
    #[serde(flatten)]
    row: WordRow,
}

async fn words(screen: Screen) -> Result<Json<Words>, Refused> {
    let rows = blocking(move || screen.desk.read(|reader| reader.scan_words())).await??;
    let veiled = rows.into_iter().map(|row| Veiled { word: VEIL, row });
    Ok(Json(Words {
        words: veiled.collect(),
        most: MOST_WORDS,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewWords {
    operation: String,
    /// 一覧のファイルを、まとめて渡せる
    words: Vec<OneWord>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OneWord {
    /// `personal`、`video`
    kind: String,
    word: String,
}

/// 使えない語が一つでもあると、どのpushも調べられなくなるので、検査と同じ部品で確かめてから足す。
fn usable(asked: Vec<OneWord>) -> Result<Vec<NewWord>, Refused> {
    let mut new = vec![];
    for (at, one) in asked.into_iter().enumerate() {
        let wrong = |say: &str| Refused::invalid(format!("探す語の{}番目は、{say}", at + 1));
        let video = match one.kind.as_str() {
            "personal" => false,
            "video" => true,
            _ => return Err(wrong("種類が `personal` でも `video` でもない")),
        };
        let word = one.word.trim().to_string();
        if word.chars().count() > LONGEST_WORD {
            return Err(wrong(&format!("長すぎる。{LONGEST_WORD}文字まで")));
        }
        new.push(NewWord { video, word });
    }
    if new.is_empty() {
        return Err(Refused::invalid("探す語がない"));
    }
    let all = new.iter().map(|one| {
        let kind = match one.video {
            true => WordKind::Video,
            false => WordKind::Personal,
        };
        (kind, one.word.clone())
    });
    Finder::new(all, []).map_err(|why| Refused::invalid(why.to_string()))?;
    Ok(new)
}

async fn add_words(screen: Screen, Quiet(ask): Quiet<NewWords>) -> Result<Json<Done>, Refused> {
    let id = number(&ask.operation, "操作")?;
    let desk = screen.desk.clone();
    let check = move || {
        // 多すぎるものは、式を作るだけで長くかかるので、先に断る
        if ask.words.len() > MOST_WORDS {
            let now = desk.read(|reader| reader.scan_words())?.len() as u64;
            return Err(ChangeError::TooManyWords { now }.into());
        }
        usable(ask.words)
    };
    let new = blocking(check).await??;
    let work = move |writer: &mut Writer, caller: &str| writer.add_scan_words(id, caller, &new);
    Ok(Json(save(screen, work).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Only {
    operation: String,
}

async fn remove_word(
    screen: Screen,
    Path(word): Path<String>,
    Body(ask): Body<Only>,
) -> Result<Json<Done>, Refused> {
    let id = number(&ask.operation, "操作")?;
    let word = number(&word, "探す語")?;
    let work = move |writer: &mut Writer, caller: &str| {
        let operation = Operation {
            id,
            name: "remove_scan_word",
            caller,
            input: &json!(word.to_string()),
        };
        writer.remove_scan_word(&operation, word)
    };
    Ok(Json(save(screen, work).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_is_kept_in_the_form_the_check_compares() {
        for (text, kept) in [
            ("example.test", &["example.test"][..]),
            (" example.test:8443 ", &["example.test:8443"]),
            // `https` と `ssh` で、比べる形が違うもの
            ("Work", &["Work", "work"]),
            ("example.test:443", &["example.test", "example.test:443"]),
            ("example.test:22", &["example.test", "example.test:22"]),
            ("[::1]:2222", &["[::1]:2222"]),
            // 送り先で書けば、一つに決まる
            ("https://Example.TEST:443/a/b.git", &["example.test"]),
            ("HTTPS://org@example.test", &["example.test"]),
            ("ssh://git@Work:22/a", &["Work"]),
        ] {
            assert_eq!(host(text).unwrap(), kept, "{text}");
            // 置いた形は、送り先を読んだ形のどれかと、ちょうど同じになる
            for one in kept {
                let same = ["https", "ssh"].iter().any(|way| {
                    let to = Destination::read(&format!("{way}://{one}/a"), Folder::new(""));
                    to.unwrap().host() == Some(one)
                });
                assert!(same, "{one}");
            }
        }
        let long = "a".repeat(LONGEST + 1);
        for text in [
            "",
            " ",
            "a b",
            "-x",
            "example.test:x",
            "example.test:99999",
            "example.test/a",
            "dev@example.test",
            "git@example.test:a/b.git",
            "http://example.test",
            "file:///a",
            "//server/share",
            r"\\server\share",
            "C:/a",
            "https://dev:secret@example.test",
            "https://example.test/?token=x",
            long.as_str(),
        ] {
            let refused = host(text).map_err(|why| format!("{why:?}"));
            let why = refused.expect_err(text);
            assert!(why.contains("invalid_input"), "{text}");
            assert!(!why.contains("secret") && !why.contains("token"), "{why}");
        }
    }

    #[test]
    fn an_address_is_kept_in_lower_case() {
        assert_eq!(address(" Dev@Example.TEST ").unwrap(), "dev@example.test");
        assert_eq!(address("dev+x@pc").unwrap(), "dev+x@pc");
        for text in [
            "",
            "dev",
            "@example.test",
            "dev@",
            "a@b@c",
            "Dev <dev@example.test>",
            "a@x.test,b@x.test",
            "mailto:dev@example.test",
            "dev@.test",
            "dev@example..test",
            "dev@example.test\nx",
        ] {
            assert!(address(text).is_err(), "{text}");
        }
    }
}
