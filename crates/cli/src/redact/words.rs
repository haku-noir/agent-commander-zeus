//! `acz redact` の、人向けの出力（`--json` なし）。見つけた所、消せたか、製品ごとの様子、消えずに残るものを並べる。

use serde_json::Value;

/// どの消去でも、消えずに残り得るもの（docs/DETAIL.md 11章「3製品から消す」）
const STAYS: [&str; 7] = [
    "base64やURLの形（`%40` など）に書き換えたもの",
    "エージェントの一時ファイル（`scratch/`）",
    "プロバイダの側に残った会話（Claude、Codex、agyが自分で持つ記録）",
    "作業フォルダのファイル",
    "ほかの場所へ写した控えと書き出し",
    "WMHとKBPで消された対象の写しのうち、ACZの控えの中にあるもの（控えの期限まで。戻せば消える）",
    "AIに送った分。鍵は、発行した側で無効にする",
];

/// `data` を、人が読む行にする。`dry` は、消さずに見た
pub(super) fn words(data: &Value, dry: bool) -> String {
    let mut lines = vec![head(data, dry)];
    match data["products"].as_array() {
        None => lines.extend(places(data)),
        Some(all) => {
            for one in all {
                lines.push(format!("{}：{}", shown(one), state(one, dry)));
                lines.extend(places(one).iter().map(|line| format!("  {line}")));
            }
            if dry {
                lines.extend(wanted(data, all));
            }
            lines.push("消えないもの：".into());
            lines.extend(STAYS.iter().map(|one| format!("  {one}")));
        }
    }
    lines.join("\n")
}

fn head(data: &Value, dry: bool) -> String {
    if dry {
        return "調べた。何も消していない。".into();
    }
    let pending = data["pending"] == true;
    if data["erased"] == true {
        let mut said = "消した。".to_owned();
        if let Some(count @ 1..) = data["backups_erased"].as_u64() {
            said.push_str(&format!("控え{count}個も直した。"));
        }
        if pending {
            said.push_str("ただし、消し切れていないか、確かめ切れていないものがある。");
        }
        return said;
    }
    match (data["products"].is_array(), pending) {
        (_, true) => "消し切れていないか、確かめ切れていないものがある。".into(),
        (true, false) => "ACZには、消す所がなかった。".into(),
        (false, false) => "同じ文字列は見つからない。何も消していない。".into(),
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn shown(side: &Value) -> &str {
    match text(&side["product"]) {
        "wmh" => "WMH",
        "kbp" => "KBP",
        _ => "ACZ",
    }
}

fn total(found: &Value) -> u64 {
    let all = found.as_array().into_iter().flatten();
    all.filter_map(|one| one["count"].as_u64()).sum()
}

/// 製品一つの様子。見たときは読めたか、消したときは消せたか
fn state(side: &Value, dry: bool) -> String {
    let why = || match text(&side["why"]) {
        "" => String::new(),
        why => format!("（{why}）"),
    };
    let found = total(&side["found"]);
    match text(&side["state"]) {
        "read" if side["unsure"] == true => {
            format!("{found}件。続けても、この製品からは消さない（わけは、下の知らせ）")
        }
        "read" if found == 0 => "見つからない".into(),
        "read" => format!("{found}件"),
        "unavailable" => format!("取得できない{}", why()),
        "unlinked" => "つないでいない".into(),
        "done" if side["unsure"] == true => "消えたか、文字列が違うか、分からない".into(),
        "done" if !side["again"].is_null() => "消した後に、また書かれている。済んでいない".into(),
        "done" if side["unchecked"] == true => {
            "消したが、また書かれていないかは確かめられなかった".into()
        }
        "done" => "消した".into(),
        "pending" => "終わっていない。残っている所がある".into(),
        "changed" => "見た後に変わったので、消していない".into(),
        "refused" => format!("断られた{}", why()),
        "unknown" => format!("消えたか分からない{}", why()),
        "waiting" => format!("まだ消していない{}", why()),
        other if dry => other.into(),
        other => format!("{other}{}", why()),
    }
}

/// 見つけた所と、ここからは消せない所
fn places(data: &Value) -> Vec<String> {
    let mut lines = vec![];
    let found = data["found"].as_array().into_iter().flatten();
    for one in found {
        let place = one["ref"].as_str().unwrap_or("参照のない所");
        let field = field(text(&one["field"]));
        lines.push(format!("{place}　{field}　{}件", one["count"]));
    }
    let outside: Vec<&Value> = data["outside"].as_array().into_iter().flatten().collect();
    if !outside.is_empty() {
        lines.push("ここからは消せない所：".into());
    }
    for one in outside {
        let at = one["at"].as_str().map(|at| format!("（{at}）"));
        let kind = kind(text(&one["kind"]));
        let place = text(&one["place"]);
        lines.push(format!("  {kind}：{place}{}", at.unwrap_or_default()));
    }
    lines
}

/// ほかの製品の言葉は、知らないものもある。そのまま出す
fn field(name: &str) -> &str {
    match name {
        "title" => "題",
        "input" => "入力",
        "utterance" => "発言",
        "tool_call" => "道具の呼び出し",
        "tool_result" => "道具の結果",
        "file_name" => "ファイル名",
        "note" => "現在地",
        "message" => "依頼と返信",
        "handover" => "引き継ぎ文",
        "attachment" => "添付",
        "approval" => "許可の記録",
        "outside" => "ほかの製品へ送った内容",
        "notice" => "知らせ",
        "instructions" => "指示と役割",
        "setting" => "設定",
        "reason" => "理由",
        "body" => "本文",
        other => other,
    }
}

fn kind(name: &str) -> &str {
    match name {
        "provider_history" => "プロバイダの側に残った会話",
        "workspace_file" => "作業フォルダのファイル",
        "export" => "前に書き出したもの",
        "unusable_backup" => "使えないので調べられない控え",
        "broken" => "壊れて移したDB",
        "backup_copy" => "ほかの場所の控え",
        "source" => "この文章が書かれた会話",
        "original" => "写した元",
        other => other,
    }
}

/// 見た後で、消すときに付けるもの
fn wanted(data: &Value, sides: &[Value]) -> Vec<String> {
    let mut lines = vec![];
    if data["needs_count"] == true {
        // 続けても呼ばない製品（`unsure`）の件数は、書くように勧めない
        let left = sides.iter().filter(|one| {
            one["state"] == "read" && one["before"]["state"] != "done" && one["unsure"] != true
        });
        let counts: Vec<String> = left
            .map(|one| format!("{}={}", text(&one["product"]), total(&one["found"])))
            .collect();
        if !counts.is_empty() {
            let counts = counts.join(",");
            lines.push(format!("消すには `--count {counts}` を付ける。"));
        }
    }
    let needs: Vec<&str> = data["needs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(text)
        .collect();
    if needs.contains(&"accept_unreachable") {
        lines.push("使えない控えと壊れて移したDBに残ることを承知で消すなら、`--accept-unreachable` を付ける。".into());
    }
    let unread: Vec<&str> = needs
        .iter()
        .filter_map(|one| one.strip_suffix("_unread"))
        .collect();
    if !unread.is_empty() {
        let unread = unread.join(",");
        lines.push(format!(
            "読めない製品を残して先に消すなら、`--accept-unread {unread}` を付ける。"
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn what_was_looked_at_is_listed_by_product_with_what_to_add() {
        let data = json!({ "erased": false, "pending": false, "needs_count": true,
            "needs": ["accept_unreachable", "kbp_unread"],
            "products": [
                { "product": "wmh", "state": "read", "outside": [],
                  "found": [{ "ref": "wmh:task/架空", "field": "body", "count": 2 }] },
                { "product": "kbp", "state": "unavailable", "why": "返事がない" },
                { "product": "acz", "state": "read",
                  "found": [{ "ref": null, "field": "setting", "count": 1 }],
                  "outside": [{ "kind": "export", "place": "架空の書き出し", "at": null }] },
            ] });
        let said = words(&data, true);
        let lines: Vec<&str> = said.lines().collect();
        assert_eq!(
            &lines[..8],
            [
                "調べた。何も消していない。",
                "WMH：2件",
                "  wmh:task/架空　本文　2件",
                "KBP：取得できない（返事がない）",
                "ACZ：1件",
                "  参照のない所　設定　1件",
                "  ここからは消せない所：",
                "    前に書き出したもの：架空の書き出し",
            ]
        );
        assert!(said.contains("`--count wmh=2,acz=1`"), "{said}");
        assert!(said.contains("`--accept-unreachable`"), "{said}");
        assert!(said.contains("`--accept-unread kbp`"), "{said}");
        assert!(said.contains("消えないもの：\n  base64"), "{said}");
    }

    /// 続きで見つからない製品は、件数を書くように勧めない。書いても呼ばないため
    #[test]
    fn a_product_that_is_not_called_again_is_not_counted() {
        let gone = json!({ "product": "wmh", "state": "read", "unsure": true, "found": [], "before": { "state": "waiting" } });
        let kbp = json!({ "product": "kbp", "state": "read", "found": [{ "ref": null, "field": "body", "count": 1 }] });
        let said = |sides: &[&Value]| {
            let data = json!({ "needs_count": true, "needs": [], "products": sides });
            words(&data, true)
        };
        let both = said(&[&gone, &kbp]);
        assert!(both.contains("`--count kbp=1`"), "{both}");
        assert!(
            both.contains("WMH：0件。続けても、この製品からは消さない"),
            "{both}"
        );
        assert!(!said(&[&gone]).contains("--count"));
    }

    #[test]
    fn what_was_erased_is_not_said_to_be_complete_while_something_is_left() {
        let one = json!({ "erased": true, "pending": true, "backups_erased": 2, "found": [], "outside": [] });
        let said = words(&one, false);
        assert_eq!(
            said,
            "消した。控え2個も直した。ただし、消し切れていないか、確かめ切れていないものがある。"
        );
        let none = json!({ "erased": false, "pending": false, "found": [], "outside": [] });
        assert_eq!(
            words(&none, false),
            "同じ文字列は見つからない。何も消していない。"
        );
        let sides = json!({ "erased": true, "pending": true, "products": [
            { "product": "kbp", "state": "pending" },
            { "product": "wmh", "state": "done", "unsure": true },
        ] });
        let said = words(&sides, false);
        assert!(
            said.contains("KBP：終わっていない。残っている所がある"),
            "{said}"
        );
        assert!(
            said.contains("WMH：消えたか、文字列が違うか、分からない"),
            "{said}"
        );
    }
}
