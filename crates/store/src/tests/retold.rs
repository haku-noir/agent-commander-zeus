//! 控えの後に消したことと、厳しくしたことを、戻したDBの変化に書き足すこと（ACZ-22・46、製品間の約束5章）。

use super::backup::take;
use super::restore::{
    ALLOW, NO_CODEX, back, break_db, done, erase_talk, fill, go, set_ai, waiting,
};
use super::*;
use acz_rules::{Provider, Reader as For};

use crate::{BackupInfo, ChangeKind, Reading, Since, Wish};

const SECRET: &str = "秘密の架空の合言葉";
const NAMES: &str = "abcdefghjkmnpq";

fn talk(writer: &mut Writer, name: char) {
    let sql = format!(
        "INSERT INTO threads (id, title, workspace_id, profile_id, ai, created_at)
             VALUES ('#t{name}', '題', '#w', '#p', '{ALLOW}', '@0');"
    );
    go(writer, &sql);
}

/// 応答し終えたTurnを足す。発言は `text`、値は `ai`
fn turn(writer: &mut Writer, name: char, number: u64, text: &str, ai: &str) {
    let thread = format!("t{name}");
    let sql = format!(
        "{} {} INSERT INTO events (id, thread_id, turn, kind, at, text)
             VALUES ('#e{name}{number}', '#{thread}', {number}, 'agent', '@3', '{text}');
         UPDATE turns SET ai = '{ai}', ai_start = '{ai}' WHERE thread_id = '#{thread}' AND number = {number};",
        waiting(&thread, number),
        done(&thread, number)
    );
    go(writer, &sql);
}

fn tighten(writer: &mut Writer, name: char, number: u64) {
    let sql = format!(
        "UPDATE turns SET ai = '{NO_CODEX}', ai_start = '{NO_CODEX}' WHERE thread_id = '#t{name}' AND number = {number}"
    );
    go(writer, &sql);
}

/// 控えの後に、いろいろに変えたDB。名前ごとの違いは、試験の表にある
fn changed() -> (Place, BackupInfo) {
    let place = empty();
    let mut writer = Writer::create(&place.root, SystemSource).unwrap();
    let writer_ = &mut writer;
    go(
        writer_,
        "INSERT INTO workspaces (id, name, kind, path, path_key, created_at) VALUES ('#w', '写真', 'folder', 'p', 'p', '@0');
         INSERT INTO profiles (id, name, created_at) VALUES ('#p', 'リード', '@0');
         INSERT INTO profile_versions VALUES ('#p', 1, '', '', '{}', '{}', '[]', '{}', '@0');",
    );
    for name in "abcdhkp".chars() {
        talk(writer_, name);
        let text = if name == 'h' { SECRET } else { "発言" };
        turn(writer_, name, 1, text, ALLOW);
    }
    let info = take(writer_);
    for name in "efgmjnq".chars() {
        talk(writer_, name);
        let text = if "mj".contains(name) {
            SECRET
        } else {
            "発言"
        };
        let ai = if name == 'n' { NO_CODEX } else { ALLOW };
        turn(writer_, name, 1, text, ai);
    }
    for name in "acdk".chars() {
        let text = if name == 'k' { SECRET } else { "発言" };
        turn(writer_, name, 2, text, ALLOW);
    }
    for (name, number) in [('a', 2), ('b', 1), ('e', 1)] {
        tighten(writer_, name, number);
    }
    set_ai(writer_, "td", NO_CODEX);
    set_ai(writer_, "tp", NO_CODEX);
    for ai in [NO_CODEX, ALLOW] {
        set_ai(writer_, "tf", ai);
        set_ai(writer_, "tq", ai);
    }
    let wish = Wish {
        op: "01QAP8QZ00M6V3H9Q2E7J5S0YD".parse().unwrap(),
        secrets: crate::Secrets::new([SECRET.to_owned()]).unwrap(),
        reason: None,
        by: None,
        continues: None,
        accept_unreachable: false,
        shown: None,
        attachments: vec![],
    };
    writer_.redact(wish).unwrap();
    erase_talk(writer_, "#th");
    erase_talk(writer_, "#tm");
    erase_talk(writer_, "#tq");
    drop(writer);
    (place, info)
}

/// 知らせの、種類、会話の名前、番号。番号がなければ「全」
fn told(place: &Place) -> Vec<String> {
    let conn = place.direct();
    let mut read = conn
        .prepare("SELECT type, thread_id, ifnull(first_turn, '全') || '' FROM changes")
        .unwrap();
    let name = |id: String| {
        let mut all = NAMES.chars();
        all.find(|name| fill(&format!("#t{name}")) == id).unwrap()
    };
    let all = read.query_map([], |row| {
        let (kind, thread, turn): (String, String, String) =
            (row.get(0)?, row.get(1)?, row.get(2)?);
        Ok(format!("{kind} {}{turn}", name(thread)))
    });
    let mut all: Vec<String> = all.unwrap().collect::<Result<_, _>>().unwrap();
    all.sort();
    all
}

/// 失われ方ごとに、知らせるものと、知らせないもの。続けて戻しても、増えない
///
/// | 名前 | 控え | 後にしたこと | 知らせ |
/// |---|---|---|---|
/// | a | ある | 後のTurnを厳しくした | 会話の全部 |
/// | b | ある | 控えにあるTurnを厳しくした | その番号 |
/// | c | ある | 後のTurnができただけ | なし |
/// | d | ある | 後のTurnができてから、会話の値を厳しくした | 初めの番号と、会話の全部 |
/// | p | ある | 会話の値を厳しくしただけ | 初めの番号 |
/// | e | ない | 厳しくした | 会話の全部 |
/// | f | ない | 厳しくして、緩め直した | なし |
/// | q | ない | 緩め直してから、会話を消した | なし |
/// | g | ない | 何も | なし |
/// | n | ない | 初めから制限があった | なし |
/// | h | ある | 秘密を消してから、会話を消した | その番号 |
/// | m | ない | 同じ | 会話の全部 |
/// | j | ない | 秘密を消した | 会話の全部 |
/// | k | ある | 後のTurnから、秘密を消した | 会話の全部 |
///
/// 今のDBが読めなければ、緩め直したことと、初めからの制限を見分けられないので、f、q、nも知らせる。pも、後のTurnがあったかが
/// 分からないので、会話の全部も知らせる
#[test]
fn acz_46_what_was_done_after_the_backup_is_told_even_if_it_is_gone() {
    let redacted = [
        "redacted h1",
        "redacted j全",
        "redacted k全",
        "redacted m全",
    ];
    for broken in [false, true] {
        let (place, info) = changed();
        if broken {
            break_db(&place);
        }
        let shut: &[&str] = match broken {
            false => &[
                "visibility a全",
                "visibility b1",
                "visibility d1",
                "visibility d全",
                "visibility e全",
                "visibility p1",
            ],
            true => &[
                "visibility a全",
                "visibility b1",
                "visibility d1",
                "visibility d全",
                "visibility e全",
                "visibility f全",
                "visibility n全",
                "visibility p1",
                "visibility p全",
                "visibility q全",
            ],
        };
        let want = [&redacted[..], shut].concat();
        for round in 0..3 {
            let done = back(&place, &info);
            assert!(done.is_ok(), "{broken} {round}: {done:?}");
            // 控えにあるTurnの分は、次の保存で知らせる
            go(
                &mut place.open().unwrap(),
                "UPDATE threads SET rev = rev + 1",
            );
            assert_eq!(told(&place), want, "{broken} {round}");
        }
    }
}

/// 厳しくしたことを、渡した先へ伝え終える前に戻したら、先の会話の分も知らせる。まだ緩い値のまま残っていても
#[test]
fn acz_22_what_was_still_being_passed_on_is_told() {
    let (place, info) = changed();
    place.raw(&fill(
        "INSERT INTO value_moves (thread_id, turn) VALUES ('#tb', 1), ('#tc', 2), ('#tg', 1)",
    ));
    for round in 0..2 {
        back(&place, &info).unwrap();
        let all = told(&place);
        for one in ["visibility c全", "visibility g全"] {
            assert_eq!(
                all.iter().filter(|told| *told == one).count(),
                1,
                "{round} {one}"
            );
        }
        // 控えにあるので、値を当て直した後の保存で知らせる
        assert!(!all.contains(&"visibility b全".into()), "{round}");
    }
}

/// 初めから読めば、もうない会話の分も、参照だけで届く。AIとして読むと、値が分からないので伏せる
#[test]
fn acz_46_what_is_gone_is_read_from_the_start() {
    let (place, info) = changed();
    let restored = back(&place, &info).unwrap();
    go(
        &mut place.open().unwrap(),
        "UPDATE threads SET rev = rev + 1",
    );
    let reader = Reader::open(&place.root).unwrap();
    let start = format!("{}:0", restored.generation);
    let kinds = ChangeKind::listed("redacted,visibility").unwrap();
    let read = |kinds: Option<&[ChangeKind]>, who: For| {
        let since = Since {
            after: Some(&start),
            kinds,
            limit: 100,
        };
        reader.changes_after(&since, &Reading::by(who)).unwrap()
    };
    let gone = format!("acz:thread/{}", fill("#te"));
    for who in [For::Human, For::Index] {
        let all = read(Some(&kinds), who);
        let items = all.data["items"].as_array().unwrap();
        assert_eq!((items.len(), all.more.limited), (10, 0));
        let one = items.iter().find(|one| one["ref"] == json!(gone)).unwrap();
        assert_eq!(
            (&one["type"], &one["first_turn"], &one["source"]),
            (&json!("visibility"), &Value::Null, &Value::Null)
        );
    }
    let ai = read(None, For::Ai(Provider("claude".into())));
    assert!(!ai.data.to_string().contains(&gone));
    // e、h、j、m
    assert_eq!(ai.more.withheld, Some(4));
}
