//! 印。控えの後に厳しくしたことと、消したこと（docs/DETAIL.md 11章「ACZを戻すとき」の4、ACZ-44）。
//!
//! 変化は、書く接続だけにある一時トリガーで拾う。操作ごとに書かないので、操作を足しても漏れない。
//! 拾う表と列は、ここの一覧で決める。列を足したら、`table_tests/marking.rs` が、拾うか、拾わない訳を
//! 書くまで落ちる。
//!
//! 印には中身を書かない。消した文字列の照合値も書かない。短い文字列は、照合値から当てられるため。

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ai::{Access, AiValue};
use crate::{Item, StoreError};

/// 控えから戻した後に、当て直すこと
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub(crate) enum Mark {
    /// AIに送ってよいかの値を厳しくした。`ai` は、その後の値
    Value {
        table: String,
        row: Vec<Value>,
        ai: AiValue,
    },
    /// 会話を消した。その会話の行は、一つずつは書かない
    Gone { thread: String },
    /// 値を確かめられないまま、会話を消した。残っている値を、消した時の値として返さない
    Unsure { thread: String },
    /// 巻き戻して、Turnを取り消した
    Undone { thread: String, turn: u64 },
    /// 秘密を消した。`columns` が空なら、行ごと。`row` がなければ、その列のすべての行
    Erased {
        table: String,
        row: Option<Vec<Value>>,
        columns: Vec<String>,
    },
    /// リポジトリを厳しくした。`ask` は、区分と方針を選び直してもらうもの
    Repository {
        id: String,
        frozen: bool,
        deny: bool,
        ask: bool,
    },
    /// 覚えたブラウザを外した
    Browser { id: String },
    /// 守りに関わる設定が変わった。中身は書けないので、変わったことだけを残す
    Changed { table: String },
    /// この行の印は、秘密を消した、この番号の分のもの。その分を中まで直した控えには、当てない
    Erasure { op: String },
    /// 消去の記録。控えから戻した後も、送り直しを見分け、消したことを知らせるために使う。中まで直した控えにも当てる
    Redacted(Redaction),
    /// 送らない場所を、秘密を含まない上のフォルダへ広げた。元の規則は消した印で消えるので、これがないと、
    /// 守りがなくなる
    Path {
        key: String,
        path: String,
        ai: AiValue,
    },
}

/// 一回の確定で消した分の記録。文字列も、理由も入れない
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Redaction {
    pub(crate) op: String,
    /// 頼まれた操作の番号か。途中で止まった操作の、二度目からの確定には、別の番号を付けるので、偽になる
    pub(crate) asked: bool,
    /// どこかで見つかった
    pub(crate) found: bool,
    pub(crate) by: Option<String>,
    pub(crate) at: String,
    /// 関わる会話と、最初のTurn
    pub(crate) talks: Vec<(String, Option<i64>)>,
}

impl Redaction {
    /// 操作の結果として返す、変わった対象
    pub(crate) fn items(&self) -> Vec<Item> {
        let item = |(thread, _): &(String, _)| Item {
            reference: format!("acz:thread/{thread}"),
            state: None,
            version: None,
            rev: None,
            created: false,
        };
        self.talks.iter().map(item).collect()
    }
}

/// 秘密が入り得る表と、行を指す列、置き換える列。
///
/// 行を指す列には、秘密の入り得る列を使わない。`path_rules` と `tool_classes` は、主キーに秘密が
/// 入り得るので、足した時刻で指す。同じ時刻の行があれば、どれも消した側に扱う。
pub(crate) const ERASED: &[(&str, &[&str], &[&str])] = &[
    ("requests", &[], &["digest"]),
    ("repositories", &["id"], &["push_refs"]),
    ("workspaces", &["id"], &["name", "path", "path_key"]),
    ("profiles", &["id"], &["name"]),
    (
        "profile_versions",
        &["profile_id", "version"],
        &[
            "instructions",
            "with_kbp",
            "run",
            "permissions",
            "skills",
            "context",
        ],
    ),
    (
        "shared_instructions",
        &["workspace_id", "version"],
        &["text"],
    ),
    ("threads", &["id"], &["title", "model", "effort"]),
    ("sessions", &["id"], &["end_reason"]),
    (
        "turns",
        &["thread_id", "number"],
        &["model", "actual_model", "effort", "end_note"],
    ),
    (
        "turn_inputs",
        &["id"],
        &["body", "attachments", "origin_ref"],
    ),
    ("messages", &["id"], &["body", "task_ref"]),
    (
        "events",
        &["id"],
        &[
            "text",
            "data",
            "result_head",
            "result_tail",
            "result_digest",
        ],
    ),
    ("notes", &["thread_id", "version"], &["content"]),
    ("given_texts", &["id"], &["text", "digest"]),
    (
        "given_items",
        &["thread_id", "turn", "position"],
        &["section", "ref", "range", "reason", "title"],
    ),
    ("turn_files", &["thread_id", "turn"], &["path"]),
    ("clearances", &["id"], &["end_reason"]),
    ("push_grants", &["id"], &["remote", "branch"]),
    (
        "approvals",
        &["id"],
        &["subject", "answer", "remote", "findings"],
    ),
    ("scan_words", &["id"], &["word"]),
    ("tool_classes", &["decided_at"], &["tool"]),
    ("path_rules", &["added_at"], &["path_key", "path"]),
    ("outbox", &["op_id"], &["input", "result", "actor"]),
    // changed は理由を区別する数。消去を当て直す文は参照だけ
    ("unsure_refs", &["id"], &["ref"]),
    ("changes", &["seq"], &["source"]),
    ("erasures", &["op_id"], &["reason", "outside"]),
    (
        "erasures_elsewhere",
        &["op_id", "product"],
        &["reason", "result"],
    ),
    ("browsers", &["id"], &["name"]),
    ("usage_records", &["id"], &["model"]),
    ("notifications", &["id"], &["body"]),
    ("attachments", &["id"], &["name", "media_type", "digest"]),
    ("settings", &["key"], &["value"]),
];

/// AIに送ってよいかの、ACZが使う値の列
pub(crate) const VALUES: &[(&str, &[&str], &str)] = &[
    ("threads", &["id"], "ai"),
    ("turns", &["thread_id", "number"], "ai"),
    ("turn_inputs", &["id"], "enforced_ai"),
    ("messages", &["id"], "enforced_ai"),
    (
        "given_items",
        &["thread_id", "turn", "position"],
        "enforced_ai",
    ),
];

/// リポジトリの、守りに関わる列
pub(crate) const REPOSITORY: &[&str] = &["audience", "push_policy", "push_refs", "frozen_at"];

/// 変わったことだけを残す設定。足したとき、消したとき、値を変えたときのどれを見るか
pub(crate) const CHANGED: &[(&str, &[&str], &str)] = &[
    ("scan_words", &["kind", "word"], "INSERT UPDATE"),
    ("tool_classes", &["class"], "INSERT UPDATE"),
    ("path_rules", &["path_key", "path", "ai"], "INSERT UPDATE"),
    ("profile_versions", &["permissions"], "INSERT"),
    ("settings", &["value"], "INSERT UPDATE DELETE"),
    // 担当と会話の結び付き。登録しただけの担当は、下の `watch` が、登録を頼んだときに拾う
    (ACTORS, &["actor", "detached_at"], "INSERT UPDATE"),
];

/// 担当に関わる変化を、この表の名前で残す
pub(crate) const ACTORS: &str = "thread_actors";

/// 使った番号。Turnの番号と、更新番号（`acz changes` の位置と、行ごとの更新番号）
pub(crate) const NUMBERS: &[(&str, &str, &str)] = &[
    ("turns", "number", "turns"),
    ("lost_turns", "last", "turns"),
    ("changes", "seq", "numbers"),
    ("threads", "rev", "numbers"),
    ("workspaces", "rev", "numbers"),
    ("profiles", "rev", "numbers"),
    ("messages", "rev", "numbers"),
];

fn key(columns: &[&str]) -> String {
    let columns: Vec<_> = columns.iter().map(|c| format!("OLD.{c}")).collect();
    format!("json_array({})", columns.join(", "))
}

/// この接続の間だけ、変化を `seen` と `used` に集める
pub(crate) fn watch(conn: &Connection) -> Result<(), StoreError> {
    let mut sql = String::from(
        "CREATE TEMP TABLE seen (what TEXT, tbl TEXT, row TEXT, col TEXT, old TEXT);
         CREATE TEMP TABLE used (turns INTEGER, numbers INTEGER);
         INSERT INTO used VALUES (0, 0);",
    );
    let mut add = |name: String, when: String, body: String| {
        sql += &format!("CREATE TEMP TRIGGER see_{name} AFTER {when} BEGIN {body} END;");
    };
    let open = "WHEN EXISTS (SELECT 1 FROM main.erase_gate)";
    for (table, row, columns) in ERASED {
        let row = key(row);
        // 会話ごと消したときに、その会話の行を省くため、どの会話かも覚える
        let thread = if IN_THREAD.contains(table) {
            "OLD.thread_id"
        } else {
            "NULL"
        };
        let each: String = columns
            .iter()
            .map(|c| {
                format!(
                    "INSERT INTO seen SELECT 'erased', '{table}', {row}, '{c}', {thread}
                     WHERE NEW.{c} IS NOT OLD.{c};"
                )
            })
            .collect();
        let whole =
            format!("INSERT INTO seen VALUES ('erased', '{table}', {row}, NULL, {thread});");
        add(
            format!("erased_{table}"),
            format!("UPDATE ON main.{table} {open}"),
            each,
        );
        // 添付は、口を開けなくても消せるので、いつも見る
        let open = if *table == "attachments" { "" } else { open };
        add(
            format!("removed_{table}"),
            format!("DELETE ON main.{table} {open}"),
            whole,
        );
    }
    for (table, row, column) in VALUES {
        add(
            format!("value_{table}"),
            format!("UPDATE OF {column} ON main.{table} WHEN NEW.{column} IS NOT OLD.{column}"),
            format!(
                "INSERT INTO seen VALUES ('value', '{table}', {}, '{column}', OLD.{column});",
                key(row)
            ),
        );
    }
    add(
        "gone".into(),
        "UPDATE OF deleted_at ON main.threads WHEN OLD.deleted_at IS NULL AND NEW.deleted_at IS NOT NULL".into(),
        "INSERT INTO seen VALUES ('gone', 'threads', json_array(OLD.id), NULL, NULL);".into(),
    );
    add(
        "undone".into(),
        "UPDATE OF undone ON main.turns WHEN OLD.undone = 0 AND NEW.undone = 1".into(),
        "INSERT INTO seen VALUES ('undone', 'turns', json_array(OLD.thread_id, OLD.number), NULL,
            OLD.thread_id);"
            .into(),
    );
    add(
        "browser".into(),
        "DELETE ON main.browsers".into(),
        "INSERT INTO seen VALUES ('browser', 'browsers', json_array(OLD.id), NULL, NULL);".into(),
    );
    let old: Vec<_> = REPOSITORY
        .iter()
        .map(|c| format!("'{c}', OLD.{c}"))
        .collect();
    for (name, when, old) in [
        ("new", "INSERT".to_owned(), "NULL".to_owned()),
        (
            "changed",
            format!("UPDATE OF {}", REPOSITORY.join(", ")),
            format!("json_object({})", old.join(", ")),
        ),
    ] {
        add(
            format!("repository_{name}"),
            format!("{when} ON main.repositories"),
            format!(
                "INSERT INTO seen VALUES ('repository', 'repositories', json_array(NEW.id), NULL, {old});"
            ),
        );
    }
    for (table, columns, whens) in CHANGED {
        for when in whens.split(' ') {
            let of = if when == "UPDATE" {
                format!(" OF {}", columns.join(", "))
            } else {
                String::new()
            };
            add(
                format!("{when}_{table}"),
                format!("{when}{of} ON main.{table}"),
                format!("INSERT INTO seen VALUES ('changed', '{table}', NULL, NULL, NULL);"),
            );
        }
    }
    add(
        "registration".into(),
        "INSERT ON main.outbox WHEN NEW.product = 'wmh' AND NEW.command = 'actor add'".into(),
        format!("INSERT INTO seen VALUES ('changed', '{ACTORS}', NULL, NULL, NULL);"),
    );
    for (table, column, kind) in NUMBERS {
        let body = format!("UPDATE used SET {kind} = max({kind}, NEW.{column});");
        add(
            format!("used_{table}"),
            format!("INSERT ON main.{table}"),
            body.clone(),
        );
        if *column == "rev" {
            add(
                format!("raised_{table}"),
                format!("UPDATE OF rev ON main.{table}"),
                body,
            );
        }
    }
    Ok(conn.execute_batch(&sql)?)
}

/// `thread_id` を持つ表
pub(crate) const IN_THREAD: &[&str] = &[
    "sessions",
    "turns",
    "turn_inputs",
    "events",
    "notes",
    "given_items",
    "turn_files",
    "clearances",
    "push_grants",
    "approvals",
    "outbox",
    "changes",
    "usage_records",
    "notifications",
    "attachments",
];

/// この接続が使った番号の、最も大きいもの。Turnと、更新番号。三つ目は、拾った変化があるか
pub(crate) fn used(conn: &Connection) -> Result<(u64, u64, bool), StoreError> {
    let sql = "SELECT turns, numbers, EXISTS (SELECT 1 FROM temp.seen) FROM temp.used";
    let mut read = conn.prepare_cached(sql)?;
    Ok(read.query_row([], |row| {
        let number = |at| row.get::<_, i64>(at).map(|n| n as u64);
        Ok((number(0)?, number(1)?, row.get(2)?))
    })?)
}

/// 秘密を消した操作の番号を、この確定の印に付ける
pub(crate) fn note_erasure(conn: &Connection, op: &str) -> Result<(), StoreError> {
    let sql = "INSERT INTO temp.seen VALUES ('erasure', 'erasures', json_array(?1), NULL, NULL)";
    conn.execute(sql, [op])?;
    Ok(())
}

/// 値を確かめられないまま消した会話を、この確定の印に付ける
pub(crate) fn note_unsure(conn: &Connection, thread: &str) -> Result<(), StoreError> {
    let sql = "INSERT INTO temp.seen VALUES ('unsure', 'threads', json_array(?1), NULL, NULL)";
    conn.execute(sql, [thread])?;
    Ok(())
}

/// 消去の記録を、この確定の印に付ける
pub(crate) fn note_redaction(conn: &Connection, redaction: &Redaction) -> Result<(), StoreError> {
    let sql = "INSERT INTO temp.seen VALUES ('redacted', 'erasures', ?1, NULL, NULL)";
    conn.execute(sql, [serde_json::to_string(redaction)?])?;
    Ok(())
}

/// 広げた「送らない場所」を、この確定の印に付ける。秘密を含まないことは、呼ぶ側が確かめる
pub(crate) fn note_path(
    conn: &Connection,
    key: &str,
    path: &str,
    ai: &AiValue,
) -> Result<(), StoreError> {
    let sql = "INSERT INTO temp.seen VALUES ('path', 'path_rules', json_array(?1, ?2), NULL, ?3)";
    conn.execute(sql, rusqlite::params![key, path, ai])?;
    Ok(())
}

struct Seen {
    what: String,
    table: String,
    row: Option<String>,
    column: Option<String>,
    old: Option<String>,
}

/// 拾った変化を、印にする。緩めただけのものは、印にならない。集めたものは空にする
pub(crate) fn collect(conn: &Connection) -> Result<Vec<Mark>, StoreError> {
    let mut read =
        conn.prepare_cached("SELECT what, tbl, row, col, old FROM temp.seen ORDER BY rowid")?;
    let seen: Vec<Seen> = read
        .query_map([], |row| {
            Ok(Seen {
                what: row.get(0)?,
                table: row.get(1)?,
                row: row.get(2)?,
                column: row.get(3)?,
                old: row.get(4)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    conn.execute("DELETE FROM temp.seen", [])?;

    let gone: BTreeSet<&String> = seen
        .iter()
        .filter(|s| s.what == "gone")
        .filter_map(|s| s.row.as_ref())
        .collect();
    let of_gone = |s: &Seen| {
        let thread = s.old.as_ref().map(|id| serde_json::json!([id]).to_string());
        thread.is_some_and(|thread| gone.contains(&thread))
    };
    let mut marks = Vec::new();
    // 同じ行を何度も変えたら、初めの値と、終わりの値で比べる
    let mut first = BTreeSet::new();
    let mut erased: BTreeMap<(&String, Option<&String>), BTreeSet<&String>> = BTreeMap::new();
    let mut whole = BTreeSet::new();
    for s in &seen {
        match s.what.as_str() {
            "erased" if of_gone(s) => {}
            "erased" => {
                // 行を指す列のない表では、どの行も同じに扱う
                let row = s.row.as_ref().filter(|row| *row != "[]");
                let columns = erased.entry((&s.table, row)).or_default();
                match &s.column {
                    Some(column) => _ = columns.insert(column),
                    None => _ = whole.insert((&s.table, row)),
                }
            }
            _ if !first.insert((&s.what, &s.table, &s.row)) => {}
            "value" => marks.extend(value(conn, s)?),
            "repository" => marks.extend(repository(conn, s)?),
            "gone" => marks.push(Mark::Gone { thread: id(s)? }),
            "unsure" => marks.push(Mark::Unsure { thread: id(s)? }),
            "undone" if of_gone(s) => {}
            "undone" => {
                let (thread, turn) = serde_json::from_str(s.row.as_deref().unwrap_or("[]"))?;
                marks.push(Mark::Undone { thread, turn });
            }
            "browser" => marks.push(Mark::Browser { id: id(s)? }),
            "erasure" => marks.push(Mark::Erasure { op: id(s)? }),
            "redacted" => {
                let redaction = serde_json::from_str(s.row.as_deref().unwrap_or("{}"))?;
                marks.push(Mark::Redacted(redaction));
            }
            "path" => {
                let [key, path]: [String; 2] =
                    serde_json::from_str(s.row.as_deref().unwrap_or("[]"))?;
                let ai = s.old.as_deref().and_then(|ai| ai.parse().ok());
                let ai = ai.unwrap_or_else(AiValue::closed);
                marks.push(Mark::Path { key, path, ai });
            }
            _ => marks.push(Mark::Changed {
                table: s.table.clone(),
            }),
        }
    }
    for (place, columns) in erased {
        let all = whole.contains(&place);
        marks.push(Mark::Erased {
            table: place.0.clone(),
            row: place.1.map(|row| serde_json::from_str(row)).transpose()?,
            columns: columns.into_iter().filter(|_| !all).cloned().collect(),
        });
    }
    with_origins(conn, marks)
}

/// 入力 `?1` の元をたどる。控えから戻すときと、担当を替えるときは、新しい行へ移し（`moved_from`）、送り直す
/// ときは、同じ内容の新しい行を作る（`resent_from`）。もう一度戻すと新しい行はなくなり、元の行に戻る
const ORIGINS: &str = "
    WITH RECURSIVE up (id) AS (
        SELECT ?1
        UNION SELECT i.moved_from FROM turn_inputs AS i JOIN up USING (id) WHERE i.moved_from IS NOT NULL
        UNION SELECT i.resent_from FROM turn_inputs AS i JOIN up USING (id) WHERE i.resent_from IS NOT NULL)
    SELECT id FROM up WHERE id <> ?1";

/// 移したか送り直した入力の印を、元の入力にも付ける
pub(crate) fn with_origins(conn: &Connection, marks: Vec<Mark>) -> Result<Vec<Mark>, StoreError> {
    let mut all = vec![];
    for mark in marks {
        let row = match &mark {
            Mark::Value { table, row, .. } if table == "turn_inputs" => Some(row),
            Mark::Erased {
                table,
                row: Some(row),
                columns,
            } if table == "turn_inputs" && !columns.is_empty() => Some(row),
            _ => None,
        };
        let Some(id) = row.and_then(|row| row.first()?.as_str()) else {
            all.push(mark);
            continue;
        };
        let mut read = conn.prepare_cached(ORIGINS)?;
        let origins = read.query_map([id], |row| row.get::<_, String>(0))?;
        let origins: Vec<String> = origins.collect::<Result<_, _>>()?;
        for origin in origins {
            let mut copy = mark.clone();
            if let Mark::Value { row, .. } | Mark::Erased { row: Some(row), .. } = &mut copy {
                *row = vec![origin.into()];
            }
            all.push(copy);
        }
        all.push(mark);
    }
    Ok(all)
}

fn row(s: &Seen) -> Result<Vec<Value>, StoreError> {
    Ok(serde_json::from_str(s.row.as_deref().unwrap_or("[]"))?)
}

/// 行を指す列が一つの表の、その値
fn id(s: &Seen) -> Result<String, StoreError> {
    let [id]: [String; 1] = serde_json::from_str(s.row.as_deref().unwrap_or("[]"))?;
    Ok(id)
}

fn value(conn: &Connection, s: &Seen) -> Result<Option<Mark>, StoreError> {
    let (_, keys, column) = VALUES
        .iter()
        .find(|(table, ..)| *table == s.table)
        .expect("拾うのは一覧の表だけ");
    let row = row(s)?;
    let at: Vec<_> = (0..keys.len())
        .map(|i| format!("{} = json_extract(?1, '$[{i}]')", keys[i]))
        .collect();
    let sql = format!(
        "SELECT {column} FROM {} WHERE {}",
        s.table,
        at.join(" AND ")
    );
    let now: Option<Option<String>> = conn
        .query_row(&sql, [&s.row], |row| row.get(0))
        .optional()?;
    let Some(Some(now)) = now else {
        return Ok(None);
    };
    // 読めない値は、どこにも送れないものとして扱う
    let now = now.parse().unwrap_or_else(|_| AiValue::closed());
    let old = s.old.as_deref().and_then(|old| old.parse().ok());
    Ok(tightened(old.as_ref(), &now).then(|| Mark::Value {
        table: s.table.clone(),
        row,
        ai: now,
    }))
}

/// 新しく送れなくなったプロバイダがあるか。前の値が分からなければ、送れないものが一つでもあるか
pub(crate) fn tightened(old: Option<&AiValue>, now: &AiValue) -> bool {
    let denies = |value: &AiValue, name: Option<&str>| {
        name.map_or(value.all(), |name| value.of(name)) == Access::Deny
    };
    let named = now
        .except()
        .chain(old.into_iter().flat_map(AiValue::except));
    named
        .map(|(name, _)| Some(name))
        .chain([None])
        .any(|name| denies(now, name) && !old.is_some_and(|old| denies(old, name)))
}

/// リポジトリの、守りに関わる値
#[derive(Default, Deserialize)]
pub(crate) struct Guarded {
    audience: Option<String>,
    push_policy: Option<String>,
    push_refs: Option<String>,
    frozen_at: Option<String>,
}

impl Guarded {
    pub(crate) fn read(conn: &Connection, db: &str, id: &str) -> Result<Option<Self>, StoreError> {
        let sql = format!(
            "SELECT {} FROM {db}.repositories WHERE id = ?1",
            REPOSITORY.join(", ")
        );
        Ok(conn
            .query_row(&sql, [id], |row| {
                Ok(Self {
                    audience: row.get(0)?,
                    push_policy: row.get(1)?,
                    push_refs: row.get(2)?,
                    frozen_at: row.get(3)?,
                })
            })
            .optional()?)
    }

    /// `old` より厳しくなったこと。`old` がなければ、初めて登録したもの
    pub(crate) fn tightened(&self, id: String, old: Option<&Self>) -> Option<Mark> {
        let narrowed = old.is_some_and(|old| {
            let policy = |of: &Self| of.push_policy.clone();
            let fewer = match (old.refs(), self.refs()) {
                (Some(old), Some(now)) => old.iter().any(|one| !now.contains(one)),
                (Some(_), None) => policy(self).is_none(),
                (None, now) => now.is_some() && policy(old).is_some(),
            };
            !old.denied()
                && !self.denied()
                && (fewer
                    || (old.audience.as_deref() == Some("private")
                        && self.audience != old.audience)
                    || (policy(old).is_some() && policy(self).is_none()))
        });
        let (frozen, denied) = old.map_or((false, false), |old| {
            (old.frozen_at.is_some(), old.denied())
        });
        let (frozen, deny) = (
            self.frozen_at.is_some() && !frozen,
            self.denied() && !denied,
        );
        (frozen || deny || narrowed).then_some(Mark::Repository {
            id,
            frozen,
            deny,
            ask: narrowed,
        })
    }

    pub(crate) fn denied(&self) -> bool {
        self.push_policy.as_deref() == Some("deny") || self.audience.as_deref() == Some("local")
    }

    fn refs(&self) -> Option<Vec<String>> {
        serde_json::from_str(self.push_refs.as_deref()?).ok()
    }
}

fn repository(conn: &Connection, s: &Seen) -> Result<Option<Mark>, StoreError> {
    let id = id(s)?;
    let old: Option<Guarded> = s.old.as_deref().map(serde_json::from_str).transpose()?;
    let now = Guarded::read(conn, "main", &id)?;
    Ok(now.and_then(|now| now.tightened(id, old.as_ref())))
}
