//! 消去の件数の確かめ（ACZ-9、ACZ-46）。

use super::backup::take;
use super::redact::{cut, holding, secrets, wish};
use super::results::{save, talk};
use super::*;
use crate::{RedactError, Wish, pending_erasures};

fn new_op() -> Ulid {
    Ids::new(SystemSource).next().unwrap()
}

/// 短い文字列は、今の会話などで当たる件数と、ちょうど同じ件数を渡したときだけ消す。控えの中の件数は含めない
#[test]
fn the_count_must_be_the_one_shown_now() {
    let place = talk();
    let mut writer = place.open().unwrap();
    save(&mut writer, "田中さんと田中さん").unwrap();
    take(&mut writer);
    let counted = |key: &str, shown| Wish { shown, ..wish(key) };
    let look = writer.redactor().look(&secrets(&["田中"])).unwrap();
    let sum: u64 = look.places.iter().map(|place| place.count).sum();
    assert_eq!((look.total, sum), (2, 2));
    assert_eq!(look.backups[0].1, 2);
    for shown in [None, Some(1), Some(3), Some(4)] {
        let refused = writer.redact(counted("田中", shown));
        assert!(
            matches!(refused, Err(RedactError::Many(2))),
            "{shown:?}: {refused:?}"
        );
    }
    // 長い文字列でも、渡せば確かめる
    let refused = writer.redact(counted("田中さんと", Some(2)));
    assert!(matches!(refused, Err(RedactError::Many(1))), "{refused:?}");

    // 用意した後に増えたら、消す直前にもう一度断る。途中の印も残さない
    let ready = writer
        .redactor()
        .prepare(counted("田中", Some(2)))
        .unwrap()
        .go();
    save(&mut writer, "田中さん").unwrap();
    let refused = writer.erase(ready).map(|_| ());
    assert!(matches!(refused, Err(RedactError::Many(3))), "{refused:?}");
    assert_eq!(place.count("events WHERE text LIKE '%田中%'"), 2);
    assert_eq!(pending_erasures(&place.root).unwrap(), []);

    // 消した後に止まっても、同じ件数のまま送り直せば終わる
    let op = new_op();
    let same = || Wish {
        op,
        ..counted("田中", Some(3))
    };
    cut(&mut writer, same(), "redact:compacted");
    drop(writer);
    let mut writer = place.open().unwrap();
    let done = writer.redact(same()).unwrap().done();
    assert!(!done.pending, "{done:?}");
    assert_eq!(holding(&place.root, "田中"), [""; 0]);
}
