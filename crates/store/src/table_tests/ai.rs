//! AIに送ってよいかの値の、Rustの側の形。

use crate::{Access, AiValue};

use super::Db;

fn read(text: &str) -> Option<AiValue> {
    text.parse().ok()
}

/// ACZ-22、ACZ-23
#[test]
fn only_one_form_is_read() {
    let some = |name: &str, access| [(name.to_owned(), access)];
    for (text, all, except) in [
        (r#"{"all":"allow"}"#, Access::Allow, vec![]),
        (r#"{ "except": {}, "all": "deny" }"#, Access::Deny, vec![]),
        (
            r#"{"all":"allow","except":{"codex":"deny"}}"#,
            Access::Allow,
            some("codex", Access::Deny).to_vec(),
        ),
        (
            r#"{"all":"deny","except":{"later-one_2":"allow"}}"#,
            Access::Deny,
            some("later-one_2", Access::Allow).to_vec(),
        ),
    ] {
        assert_eq!(read(text), AiValue::new(all, except).ok(), "{text}");
    }
    for bad in [
        r#"{"all":"deny","all":"allow"}"#,
        r#"{"all":"allow","except":{"codex":"deny","codex":"allow"}}"#,
        r#"{"all":"allow","except":{"codex":"deny"},"except":{}}"#,
        r#"{"all":"allow","except":{"CODEX":"deny"}}"#,
        r#"{"all":"allow","except":{"codex ":"deny"}}"#,
        r#"{"all":"allow","except":{"":"deny"}}"#,
        r#"{"all":"allow","except":{"codex":42}}"#,
        r#"{"all":"allow","except":{"codex":"maybe"}}"#,
        r#"{"all":"allow","except":[]}"#,
        r#"{"all":"allow","except":null}"#,
        r#"{"all":"allow","later":1}"#,
        r#"{"all":"ALLOW"}"#,
        r#"{"ALL":"allow"}"#,
        r#"{"except":{}}"#,
        r#"["allow",{}]"#,
        r#"{"all":{"allow":null}}"#,
        r#"{"all":"allow","except":{"codex":{"deny":null}}}"#,
        r#"{"all":"allow"} {}"#,
        "{all:'allow'}",
        "",
    ] {
        assert_eq!(read(bad), None, "{bad}");
    }
    let twice = [Access::Deny, Access::Allow].map(|access| ("codex".to_owned(), access));
    assert!(AiValue::new(Access::Allow, twice).is_err());
}

/// 約束の試験データ。3製品が、同じ文字列を同じように読む
#[test]
fn the_shared_cases_are_read_the_same_way() {
    let cases = include_str!("../../../../contracts/kbp-io/visibility-cases.json");
    let cases: serde_json::Value = serde_json::from_str(cases).unwrap();
    let cases = cases["parse"].as_array().unwrap();
    assert_eq!(cases.len(), 17);
    for case in cases {
        let found = read(case["text"].as_str().unwrap());
        assert_eq!(found.is_some(), case["ok"].as_bool().unwrap(), "{case}");
        let Some(found) = found else { continue };
        let name = |access| match access {
            Access::Allow => "allow",
            Access::Deny => "deny",
        };
        let except: serde_json::Map<_, _> = found
            .except()
            .map(|(provider, access)| (provider.to_owned(), name(access).into()))
            .collect();
        let value = serde_json::json!({"all": name(found.all()), "except": except});
        assert_eq!(value, case["value"], "{case}");
    }
}

/// 書いた値は、同じ値として読める。表の側だけが受け入れる形は、読むときに断る
#[test]
fn a_value_goes_through_the_table_unchanged() {
    let db = Db::new();
    let except = [("codex".to_owned(), Access::Deny)];
    let value = AiValue::new(Access::Allow, except).unwrap();
    let write = "UPDATE threads SET ai = ?1";
    db.0.execute(write, [&value]).unwrap();
    let back = || {
        let sql = "SELECT ai FROM threads LIMIT 1";
        db.0.query_row(sql, [], |row| row.get::<_, AiValue>(0))
    };
    assert_eq!(back().unwrap(), value);
    db.0.execute(write, [r#"{"all":"deny","all":"allow"}"#])
        .unwrap();
    assert!(back().is_err());
}
