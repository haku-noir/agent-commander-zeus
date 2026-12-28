//! 題や名前に混ざった、向きを変える文字が、画面のどこでも印になることを通す。直す欄には、元のまま入る。

mod common;
// 画面を操る部品のうち、ここで使わないものがある
#[allow(dead_code)]
#[path = "common/edge.rs"]
mod edge;

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;
use edge::{Edge, web};

/// `of` の最初の一つの文字
#[track_caller]
fn words(edge: &mut Edge, of: &str, want: &str) {
    let read = format!("document.querySelector('{of}')?.textContent");
    edge.wait(&format!("!!({read})"));
    assert_eq!(edge.eval(&read), Value::from(want), "{of}");
}

#[test]
fn a_hidden_character_in_a_name_is_marked_wherever_it_is_shown() {
    let Some(web) = web() else { return };
    let kind = Kind::Claude;
    let notify = ["acz", "notify", "--body", "知らせ文\u{202e}後"];
    let script = kind
        .begin(Script::new().with(launch(1)))
        .with(json!({ "do": "run", "argv": notify }))
        .with(json!({ "do": "ask", "command": ASKED }))
        .then("complete");
    let mut house = House::with(kind, &script, "");
    house.web = Some(web);
    house.sql(
        "UPDATE threads SET title = '題' || char(8238) || '終';
         UPDATE workspaces SET name = '場' || char(8238) || '所';
         UPDATE profiles SET name = '役' || char(8238) || '割'",
    );
    let _live = house.start();
    house.say("始めて");
    house.until(
        "SELECT count(*) FROM notifications WHERE kind = 'agent'",
        "1",
    );

    let mut edge = Edge::open();
    edge.width(1280);
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");

    let title = "題⟨U+202E⟩終";
    edge.press("会話");
    words(&mut edge, ".row .title", title);
    edge.press(title);
    words(&mut edge, "main.talk h1 span", title);
    edge.see("場⟨U+202E⟩所 ・ 役⟨U+202E⟩割");
    // 直す欄に印を入れると、保存したときに、題が印の文字になる
    edge.eval("document.querySelector('main.talk header details').open = true");
    assert_eq!(
        edge.eval("document.querySelector('main.talk header details input').value"),
        json!("題\u{202e}終")
    );

    edge.press("あなたの番");
    edge.see("コマンドを実行する");
    words(&mut edge, ".head button", title);

    edge.press("知らせ");
    words(&mut edge, "[aria-label=\"知らせの組\"] h2 button", title);
    words(
        &mut edge,
        "[aria-label=\"知らせの組\"] pre",
        "知らせ文⟨U+202E⟩後",
    );
    assert!(!edge.shown().contains('\u{202e}'));
}
