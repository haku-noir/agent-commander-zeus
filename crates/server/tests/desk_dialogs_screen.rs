//! 窓を開いたまま幅が変わっても、見えて、閉じられて、ほかを押せる。本物のサーバーと画面で通す。

mod common;
// 画面を操る部品のうち、ここで使わないものがある
#[allow(dead_code)]
#[path = "common/edge.rs"]
mod edge;

use acz_fake_provider::harness::Script;

use common::live::*;
use edge::{Edge, web};

const WIDE: u32 = 1280;
/// 右の欄も一覧も、同時には出ない幅
const NARROW: u32 = 390;

/// 絵を一つ、入力欄に落とす
const DROP: &str = "(async () => {
  const canvas = Object.assign(document.createElement('canvas'), { width: 64, height: 48 });
  canvas.getContext('2d').fillRect(8, 8, 32, 32);
  const png = await new Promise((done) => canvas.toBlob(done, 'image/png'));
  const files = new DataTransfer();
  files.items.add(new File([png], '架空の写し.png'));
  document.querySelector('footer.compose').dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: files }));
})()";

/// その要素の真ん中を押すと、その要素に届く
fn reaches(found: &str) -> String {
    format!(
        "(() => {{ const one = {found}; if (!one) return false; const box = one.getBoundingClientRect();
          const at = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
          return box.height > 0 && one.contains(at); }})()"
    )
}

/// 狭めても窓が見えて、閉じる言葉のボタンを押せる。閉じた後は、上の帯を押せる
#[track_caller]
fn narrowed(edge: &mut Edge, close: &str) {
    edge.width(NARROW);
    edge.wait("!matchMedia('(min-width: 720px)').matches");
    let button = format!(
        "[...document.querySelectorAll('dialog[open] button')].find(one => one.textContent === '{close}')"
    );
    edge.wait(&reaches(&button));
    // 閉じている添付の窓にも同じ言葉のボタンがあるので、開いている方を押す
    edge.eval(&format!("{button}.click()"));
    edge.wait("!document.querySelector('dialog[open]')");
    edge.wait(&reaches("document.querySelector('nav button')"));
}

#[test]
fn a_dialog_stays_usable_when_the_width_narrows() {
    let Some(web) = web() else { return };
    let script = Kind::Claude.begin(Script::new());
    let script = script.with(text("見ました")).then("complete");
    let mut house = House::new(Kind::Claude, &script);
    house.web = Some(web);
    let _live = house.start();
    let mut edge = Edge::open();
    edge.width(WIDE);
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press("会話");
    edge.press("題のない会話");
    edge.wait("!!document.querySelector('footer.compose')");
    edge.eval(DROP);
    edge.wait("!!document.querySelector('footer.compose .chips li')");
    edge.miss("上げている");
    edge.fill("入力", "この写しを見てください");
    edge.press("送る");
    edge.see("見ました");
    let reference = "wmh:task/00000000000000000000000072";
    edge.press("参照先を足す");
    edge.fill("参照先の文", reference);
    // 添付にも「保存」があるので、現在地の方を押す
    edge.wait("(() => { const one = document.querySelector('.side .draft button'); one?.click(); return !!one; })()");

    // 右の欄の窓。狭い幅で右の欄を一度も開いていないと、欄ごと外れる
    let peek = format!("{reference} の中身を見る");
    edge.press(&peek);
    edge.see("対象の中身");
    narrowed(&mut edge, "閉じる");

    // 一度開いた後は、欄は残ったまま隠れる
    edge.press("現在地");
    edge.press("会話へ戻る");
    edge.width(WIDE);
    edge.press(&peek);
    edge.see("対象の中身");
    narrowed(&mut edge, "閉じる");

    // 会話の一覧の窓。狭い幅で会話を開いていると、一覧が隠れる
    edge.width(WIDE);
    edge.press("新しい会話");
    edge.see("作業場所");
    narrowed(&mut edge, "やめる");

    // 会話の欄の窓。狭い幅で右の欄を出していると、会話の欄が隠れる
    edge.press("現在地");
    edge.width(WIDE);
    edge.press("プロバイダを替える");
    edge.see("プロバイダを替える");
    narrowed(&mut edge, "やめる");

    edge.width(WIDE);
    edge.wait("[...document.querySelectorAll('.attached img')].some(one => one.complete && one.naturalWidth > 0)");
    edge.eval("document.querySelector('button.thumb').click()");
    edge.width(NARROW);
    edge.wait(&reaches("document.querySelector('dialog[open] img')"));
    // 大きな絵の窓は、どこを押しても閉じる
    edge.eval("document.querySelector('dialog[open]').click()");
    edge.wait("!document.querySelector('dialog[open]')");
    edge.wait(&reaches("document.querySelector('nav button')"));
    assert_eq!(edge.wrong, Vec::<String>::new());
}

/// 画面を操る部品：名前がぴったりのボタンが押せない間は、初めが同じ別のボタンを押さずに待つ。選ぶ欄は、値が現れるまで待つ
#[test]
fn the_driver_waits_for_the_named_button_and_the_value() {
    let Some(_) = web() else { return };
    let mut edge = Edge::open();
    edge.eval(
        r#"document.body.innerHTML = '<button disabled>直す</button><button>直す…</button><select aria-label="先"></select>';
        window.pressed = [];
        document.querySelectorAll('button').forEach((one) => one.onclick = () => window.pressed.push(one.textContent));
        setTimeout(() => {
            document.querySelector('button').disabled = false;
            document.querySelector('select').innerHTML = '<option value="a">A</option><option value="b">B</option>';
        }, 500)"#,
    );
    edge.press("直す");
    edge.fill("先", "b");
    let done = edge.eval("[window.pressed, document.querySelector('select').value]");
    assert_eq!(done, serde_json::json!([["直す"], "b"]));
}

/// 控えから戻して失われた番号は、会話のその場所に印が出る
#[test]
fn numbers_lost_by_a_restore_are_marked_in_the_talk() {
    let Some(web) = web() else { return };
    let script = Kind::Claude.begin(Script::new()).then("complete");
    let mut house = House::new(Kind::Claude, &script);
    house.web = Some(web);
    let _live = house.start();
    house.say("一番の発言");
    house.until("SELECT group_concat(state) FROM turns", "completed");
    // 戻すと残る形（使った番号より後の範囲）を、直に書く
    house.sql(
        "INSERT INTO lost_turns SELECT thread_id, 3, 4, '2030-01-01T00:00:00.000Z' FROM turns LIMIT 1",
    );
    let mut edge = Edge::open();
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press("会話");
    // 題のない会話は、初めの発言で呼ぶ
    edge.press("一番の発言");
    edge.see("3〜4番は、控えから戻して失われた。");
    assert_eq!(edge.wrong, Vec::<String>::new());
}
