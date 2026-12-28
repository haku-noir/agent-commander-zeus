//! 設定の「使った量」を画面で通す。本物のサーバーと画面に、使用量を知らせる偽のCLIをつなぐ。

mod common;
// 画面を操る部品のうち、ここで使わないものがある
#[allow(dead_code)]
#[path = "common/edge.rs"]
mod edge;

use acz_fake_provider::harness::Script;
use serde_json::json;

use common::live::*;
use edge::{Edge, web};

/// 使用量を知らせなかった応答は、0にせず、数が分からないと示し、合計は分かる分だけと書く
#[test]
fn an_answer_without_a_count_is_not_read_as_nothing() {
    let Some(web) = web() else { return };
    let counted = Kind::Claude.begin(Script::new());
    let script = counted
        .with(json!({ "do": "usage", "input_tokens": 1500, "output_tokens": 20 }))
        .then("complete");
    let script = Kind::Claude.begin(script).then("complete");
    let mut house = House::new(Kind::Claude, &script);
    house.web = Some(web);
    let _live = house.start();
    let done = "SELECT count(*) FROM turns WHERE state = 'completed'";
    house.say("一つ目");
    house.until(done, "1");

    let mut edge = Edge::open();
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press("設定");
    edge.see("使った量");
    edge.see("1,500");
    edge.miss("合計は、分かる分だけ");

    // 開いたまま、次の応答が終わる
    house.say("二つ目");
    house.until(done, "2");
    edge.see("1件の応答は、数が分からない。合計は、分かる分だけ。");
    edge.see("1,500以上");
}

/// 残り枠は、知らされるまで「まだ知らされていない」と書き、戻る時刻を過ぎた値は、今の値にしない
#[test]
fn a_window_not_yet_told_is_not_shown_as_left() {
    let Some(web) = web() else { return };
    let told = |used: u32, resets_at: i64| {
        let step = json!({ "do": "quota", "used_percent": used, "resets_at": resets_at });
        Kind::Claude
            .begin(Script::new())
            .with(step)
            .then("complete")
    };
    let second = json!({ "do": "quota", "used_percent": 40, "resets_at": 1 });
    let script = told(40, 1_900_000_000);
    let script = Kind::Claude.begin(script).with(second).then("complete");
    let mut house = House::new(Kind::Claude, &script);
    house.web = Some(web);
    let _live = house.start();
    house.sql("UPDATE threads SET title = '枠の' || char(8238) || '会話'");

    let mut edge = Edge::open();
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press("設定");
    edge.see("Claude：まだ知らされていない");
    edge.see("Codex：まだ知らされていない");
    edge.miss("%使った");

    house.say("一つ目");
    edge.see("5h（5時間）：40%使った。上限まで余裕がある");
    edge.see("に知らされた");
    // 会話ごとの表の題は、印を付けて出す
    edge.eval("document.querySelectorAll('details').forEach(one => one.open = true)");
    edge.see("枠の⟨U+202E⟩会話");

    house.say("二つ目");
    edge.see("戻る時刻を過ぎた。今の値は、まだ知らされていない");
    edge.miss("40%使った");
}
