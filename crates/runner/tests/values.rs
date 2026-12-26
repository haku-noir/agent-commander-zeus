//! 値の見直しの残りを、ほかに保存がなくても、探す係が終えること（docs/DETAIL.md 9章「後からたどれるようにする」）。

mod common;

use common::play::*;
use common::*;

#[test]
fn what_is_left_to_follow_is_finished_without_another_save() {
    let play = play();
    let (stage, first) = play.answering();
    stage.completed(first);
    play.until_states("completed");
    // 前の回が、上限で止まった後の形
    play.place.raw(&format!(
        "UPDATE turns SET ai = '{{\"all\":\"deny\"}}', ai_start = '{{\"all\":\"deny\"}}' WHERE number = 1;
         INSERT INTO value_moves (thread_id, turn) VALUES ('{:026}', 0)
             ON CONFLICT DO NOTHING",
        A.0
    ));
    play.place.until("SELECT count(*) FROM value_moves", "0");
    play.place.until(
        "SELECT count(*) FROM changes WHERE type = 'visibility'",
        "1",
    );
    play.finish();
}
