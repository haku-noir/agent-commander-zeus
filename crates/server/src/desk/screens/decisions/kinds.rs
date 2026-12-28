//! 画面から送れる操作の表。ここに書いていない操作と項目は、製品に渡さない。中身の意味は、製品が確かめる。

use acz_store::AiValue;
use serde_json::{Map, Value};

use crate::desk::http::Refused;
use crate::desk::peers::Product;

#[derive(Clone, Copy, PartialEq)]
pub enum Type {
    Text,
    /// 空でもよい文。空なら、消す
    Free,
    /// 文か、外すときの `null`
    Maybe,
    Yes,
    /// 選択肢の番号
    No,
    /// 参照か番号か文の並び
    Texts,
    /// 項目のある行の並び（選択肢、達成条件）
    Rows,
    /// AIに送ってよいかの値
    Ai,
}

pub struct Kind {
    pub what: &'static str,
    pub product: Product,
    pub command: &'static str,
    /// 対象の種類
    pub of: &'static [&'static str],
    pub needs: &'static [(&'static str, Type)],
    pub may: &'static [(&'static str, Type)],
    /// 新しく作る。参照も更新番号もない
    pub is_new: bool,
}

use Type::{Ai, Free, Maybe, No, Rows, Text, Texts, Yes};

pub const KINDS: &[Kind] = &[
    Kind {
        what: "question.ask",
        product: Product::Wmh,
        command: "question ask",
        of: &["question"],
        needs: &[("kind", Text), ("title", Text), ("text", Text)],
        may: &[
            ("summary", Free),
            ("recommended_reason", Free),
            ("options", Rows),
            ("recommended", No),
            ("to", Text),
            ("person_only", Yes),
            ("requester", Text),
            ("targets", Texts),
            ("links", Texts),
            ("ai", Ai),
            ("external", Text),
        ],
        is_new: true,
    },
    Kind {
        what: "question.edit",
        product: Product::Wmh,
        command: "question edit",
        of: &["question"],
        needs: &[],
        may: &[
            ("title", Text),
            ("text", Text),
            ("summary", Free),
            ("recommended_reason", Free),
            ("options", Rows),
            ("recommended", No),
            ("person_only", Yes),
            ("requester", Text),
            ("targets", Texts),
            ("links", Texts),
        ],
        is_new: false,
    },
    Kind {
        what: "question.answer",
        product: Product::Wmh,
        command: "question answer",
        of: &["question"],
        needs: &[("kind", Text), ("text", Text)],
        may: &[("evidence", Texts)],
        is_new: false,
    },
    Kind {
        what: "question.conclude",
        product: Product::Wmh,
        command: "question conclude",
        of: &["question"],
        needs: &[],
        may: &[
            ("choice", No),
            ("text", Text),
            ("scope", Text),
            ("evidence", Texts),
            ("for_old_target", Yes),
        ],
        is_new: false,
    },
    Kind {
        what: "question.defer",
        product: Product::Wmh,
        command: "question defer",
        of: &["question"],
        needs: &[("condition", Text)],
        may: &[("reason", Text)],
        is_new: false,
    },
    Kind {
        what: "question.withdraw",
        product: Product::Wmh,
        command: "question withdraw",
        of: &["question"],
        needs: &[("reason", Text)],
        may: &[],
        is_new: false,
    },
    Kind {
        what: "question.reopen",
        product: Product::Wmh,
        command: "question reopen",
        of: &["question"],
        needs: &[("reason", Text)],
        may: &[],
        is_new: false,
    },
    Kind {
        what: "task.add",
        product: Product::Wmh,
        command: "task add",
        of: &["task"],
        needs: &[("title", Text)],
        may: &[
            ("summary", Free),
            ("purpose", Free),
            ("scope", Free),
            ("out_of_scope", Free),
            ("integrate_into", Free),
            ("conditions", Texts),
            ("inputs", Texts),
            ("goals", Texts),
            ("projects", Texts),
            ("derived_from", Texts),
            ("requester", Text),
            ("assignee", Text),
            ("parent", Text),
            ("ready", Yes),
            ("ai", Ai),
            ("external", Text),
        ],
        is_new: true,
    },
    Kind {
        what: "task.edit",
        product: Product::Wmh,
        command: "task edit",
        of: &["task"],
        needs: &[],
        may: &[
            ("title", Text),
            ("summary", Free),
            ("purpose", Free),
            ("scope", Free),
            ("out_of_scope", Free),
            ("integrate_into", Free),
            ("conditions", Texts),
            ("inputs", Texts),
            ("goals", Texts),
            ("projects", Texts),
            ("derived_from", Texts),
            ("requester", Text),
            ("assignee", Maybe),
            ("parent", Maybe),
            ("reason", Text),
        ],
        is_new: false,
    },
    Kind {
        what: "task.ready",
        product: Product::Wmh,
        command: "task ready",
        of: &["task"],
        needs: &[],
        may: &[],
        is_new: false,
    },
    Kind {
        what: "task.accept",
        product: Product::Wmh,
        command: "task accept",
        of: &["task"],
        needs: &[("report", Text)],
        may: &[("meets_current", Yes), ("note", Text)],
        is_new: false,
    },
    Kind {
        what: "task.return",
        product: Product::Wmh,
        command: "task return",
        of: &["task"],
        needs: &[("reason", Text)],
        may: &[],
        is_new: false,
    },
    Kind {
        what: "task.correct",
        product: Product::Wmh,
        command: "task correct",
        of: &["task"],
        needs: &[("reason", Text)],
        may: &[],
        is_new: false,
    },
    Kind {
        what: "task.cancel",
        product: Product::Wmh,
        command: "task cancel",
        of: &["task"],
        needs: &[("reason", Text)],
        may: &[("keep", Texts), ("end_runs", Yes)],
        is_new: false,
    },
    Kind {
        what: "task.reopen",
        product: Product::Wmh,
        command: "task reopen",
        of: &["task"],
        needs: &[("reason", Text)],
        may: &[("detach", Yes)],
        is_new: false,
    },
    Kind {
        what: "run.settle",
        product: Product::Wmh,
        command: "run settle",
        of: &["run"],
        needs: &[("to", Text), ("reason", Text)],
        may: &[],
        is_new: false,
    },
    Kind {
        what: "goal.add",
        product: Product::Wmh,
        command: "goal add",
        of: &["goal"],
        needs: &[("title", Text)],
        may: &[
            ("summary", Free),
            ("outcome", Free),
            ("scope", Free),
            ("out_of_scope", Free),
            ("criteria", Rows),
            ("assignee", Text),
            ("requester", Text),
            ("projects", Texts),
            ("derived_from", Texts),
            ("ai", Ai),
            ("external", Text),
        ],
        is_new: true,
    },
    Kind {
        what: "goal.edit",
        product: Product::Wmh,
        command: "goal edit",
        of: &["goal"],
        needs: &[],
        may: &[
            ("title", Text),
            ("summary", Free),
            ("outcome", Free),
            ("scope", Free),
            ("out_of_scope", Free),
            ("criteria", Rows),
            ("assignee", Maybe),
            ("requester", Text),
            ("projects", Texts),
            ("derived_from", Texts),
            ("reason", Text),
        ],
        is_new: false,
    },
    Kind {
        what: "goal.start",
        product: Product::Wmh,
        command: "goal start",
        of: &["goal"],
        needs: &[],
        may: &[],
        is_new: false,
    },
    Kind {
        what: "goal.assess",
        product: Product::Wmh,
        command: "goal assess",
        of: &["goal"],
        needs: &[("criterion", Text), ("result", Text)],
        may: &[("evidence", Texts), ("note", Text)],
        is_new: false,
    },
    Kind {
        what: "goal.achieve",
        product: Product::Wmh,
        command: "goal achieve",
        of: &["goal"],
        needs: &[],
        may: &[("note", Text)],
        is_new: false,
    },
    Kind {
        what: "goal.abandon",
        product: Product::Wmh,
        command: "goal abandon",
        of: &["goal"],
        needs: &[("reason", Text)],
        may: &[],
        is_new: false,
    },
    Kind {
        what: "goal.reopen",
        product: Product::Wmh,
        command: "goal reopen",
        of: &["goal"],
        needs: &[("reason", Text)],
        may: &[],
        is_new: false,
    },
    Kind {
        what: "grant.give",
        product: Product::Wmh,
        command: "grant give",
        of: &["goal", "task", "doc"],
        needs: &[("right", Text), ("to", Text)],
        may: &[("may_delegate", Yes), ("on_behalf_of", Text)],
        is_new: false,
    },
    Kind {
        what: "grant.revoke",
        product: Product::Wmh,
        command: "grant revoke",
        of: &["goal", "task", "doc"],
        needs: &[("grant", Text)],
        may: &[("reason", Text)],
        is_new: false,
    },
    Kind {
        what: "visibility",
        product: Product::Wmh,
        command: "visibility",
        of: &[
            "goal", "question", "task", "run", "report", "artifact", "doc", "project",
        ],
        needs: &[],
        may: &[
            ("ai", Ai),
            ("external", Text),
            ("linked", Yes),
            ("reason", Text),
        ],
        is_new: false,
    },
    Kind {
        what: "proposal.accept",
        product: Product::Kbp,
        command: "proposal accept",
        of: &["proposal"],
        needs: &[],
        may: &[("note", Text)],
        is_new: false,
    },
    Kind {
        what: "proposal.return",
        product: Product::Kbp,
        command: "proposal return",
        of: &["proposal"],
        needs: &[("reason", Text)],
        may: &[],
        is_new: false,
    },
    Kind {
        what: "proposal.reject",
        product: Product::Kbp,
        command: "proposal reject",
        of: &["proposal"],
        needs: &[("reason", Text)],
        may: &[],
        is_new: false,
    },
];

pub fn right(kind: Type, value: &Value) -> bool {
    let all =
        |fits: &dyn Fn(&Value) -> bool| value.as_array().is_some_and(|all| all.iter().all(fits));
    match kind {
        Text => value.as_str().is_some_and(|text| !text.trim().is_empty()),
        Free => value.is_string(),
        Maybe => value.is_null() || right(Text, value),
        Yes => value.is_boolean(),
        No => value.as_u64().is_some_and(|no| no > 0),
        Texts => all(&|one| right(Text, one)),
        Rows => all(&|one| one.as_object().is_some_and(|one| !one.is_empty())),
        Ai => value.is_object() && value.to_string().parse::<AiValue>().is_ok(),
    }
}

/// どれか一つは要る項目
const ANY: [(&str, [&str; 2]); 2] = [
    ("question.conclude", ["choice", "text"]),
    ("visibility", ["ai", "external"]),
];

/// 渡す中身を確かめる。知らない項目は、黙って落とさずに断る
pub fn checked(kind: &Kind, input: &Map<String, Value>) -> Result<(), Refused> {
    let known = || kind.needs.iter().chain(kind.may);
    for (name, value) in input {
        let fits = known().any(|(one, of)| one == name && right(*of, value));
        if !fits {
            return Err(Refused::invalid(format!(
                "`input` の `{name}` は、`{}` では使えないか、書き方が違う",
                kind.what
            )));
        }
    }
    let mut needs = kind.needs.iter();
    if let Some((name, _)) = needs.find(|(name, _)| !input.contains_key(*name)) {
        return Err(Refused::invalid(format!("`input` に `{name}` が要る")));
    }
    let any = ANY.iter().find(|(what, _)| *what == kind.what);
    if let Some((_, [a, b])) =
        any.filter(|(_, any)| !any.iter().any(|one| input.contains_key(*one)))
    {
        return Err(Refused::invalid(format!(
            "`input` に `{a}` か `{b}` が要る"
        )));
    }
    if kind.what.ends_with(".edit") && input.keys().all(|name| name == "reason") {
        return Err(Refused::invalid("`input` に、直す項目が要る"));
    }
    Ok(())
}
