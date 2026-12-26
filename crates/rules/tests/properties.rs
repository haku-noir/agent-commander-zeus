//! 性質の試験。Turnの操作（T1〜T15）と配送の操作（M1〜M8）を混ぜた列を自動で作り、
//! どの順でも決まりが破れないことを確かめる。
//!
//! `models/AczTurn.tla` と `models/AczMessage.tla` の `Next` の動きをどちらも含み、モデルにない
//! 複数の差し込み、一部だけの完了、番号の違う知らせ、準備の失敗、時刻、計画した停止も加える。
//! 規則は `decide_in`、`decide_message`、`follow_up`、`find_cycles` だけから使う。プロバイダと、
//! 落ちると消えるメモリは、ここの代役が受け持つ。規則がすべきことは、代役では補わない。

mod common;
#[path = "common/world.rs"]
mod world;

fn explore(seed: u8, often: &[&str]) {
    let seen = world::explore(seed, often, 500, || Box::new(()));
    world::check_seen(&seen, often);
}

// ACZ-1〜8、11〜14、23、36、50、51。どの順で行っても破れない。
// 並べて走らせるために分け、それぞれで多めに選ぶ操作を変える。

#[test]
fn acz_1_to_51_hold_in_any_order_balanced() {
    explore(1, &["arrive", "user-drop"]);
}

/// 差し込みを多めにする。複数でも、一つの入力は二度届かない（ACZ-2）。
#[test]
fn acz_2_and_the_rest_hold_with_many_steers() {
    explore(2, &["steer", "steer-lost", "steer-reject", "late-proof"]);
}

/// 送ると決めてから受領までの間に、落ちる、戻る、取り下げるを多めに挟む。
#[test]
fn acz_2_7_8_and_the_rest_hold_around_the_write() {
    let often = [
        "return",
        "silent-exit",
        "withdraw",
        "crash",
        "write-any",
        "commit",
        "user-drop",
    ];
    explore(3, &often);
}

/// 依頼、催促、片付けを多めにする。
#[test]
fn acz_13_14_36_50_51_and_the_rest_hold_with_many_messages() {
    explore(4, &["chat", "complete", "check", "ask-person", "withhold"]);
}

/// 計画した停止、中断、起動し直しを多めにする。
#[test]
fn acz_36_51_and_the_rest_hold_with_many_interruptions() {
    explore(5, &["planned-stop", "interrupt", "crash"]);
}

/// 書けないこと、書けたか分からないこと、利用上限と続きを多めにする。
#[test]
fn acz_1_2_8_and_the_rest_hold_when_writes_fail_and_limits_come() {
    let often = [
        "write-fails",
        "unsure",
        "limit",
        "limit-over",
        "limit-moved",
    ];
    explore(7, &often);
}

#[test]
fn acz_1_to_51_hold_in_other_orders() {
    explore(6, &["self-start", "abandon", "hold", "time"]);
}

/// 巻き戻しを混ぜても、一つの入力は二度届かず、失われない。
#[test]
fn acz_2_3_and_the_rest_hold_with_rewinds() {
    explore(8, &["rewind", "chat", "complete"]);
}
