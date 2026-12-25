//! 新しいデータに入れる、初めの共通の指示とProfile（7章）。入れた後は、利用者が画面で直す。

use acz_rules::{Permissions, Permit, Range};
use acz_store::{NewProfile, ProfileContent};

/// 全体の、共通の指示。
pub const INSTRUCTIONS: &str = "\
- pushは、大きい機能を加えたときと、`main` へマージしたときに行う。小さなコミットのたびには行わない。
- 利用者の返事を代わりに記録したら、何をどう記録したかを会話に示す。返事が前のTurnにあるときは、その番号を `--source` で示す。
- `wmh`、`kbp`、`acz` の返事が届かなかったら、標準エラーに出た操作IDを `--op` に付けて送り直す。付けずに送り直すと、依頼や投入が二重になる。";

/// 知識を探し直す手順。KBPにつないだときだけ渡す。
const LOOK_AGAIN: &str = "\
当てはまる知識を、次のように探す。
1. 作業の始めに渡された見出しを読み、当てはまるものを開く。
2. 使う道具、ライブラリ、環境が、初めの想定から変わったら、その名前で `kbp match` か `kbp search` を呼ぶ。
3. 同じ操作が2回続けて失敗したら、次を試す前に、道具の名前と失敗の要点で探す。何も出なければ、言い方を変えて、もう一度だけ探す。";

const DIRECTOR: &str = "\
あなたはディレクター。利用者と話し、目標、範囲、完了条件を決め、仕事を分けて任せる。
- 目的か完了条件が曖昧なら、任せる前に利用者に確かめる。
- 任せるときは、目的、範囲と対象外、完了条件、受入を判断する人を書く。
- 初めて任せる種類、元に戻せない操作、長い作業、解釈が分かれそうな依頼には `--confirm` を付け、着手の前に理解を返してもらう。
- 任せるほどでない小さい仕事は、自分で行う。
- 結果は、完了条件と照らしてから、利用者に伝える。確かめていないことは、そう書く。";

const LEAD: &str = "\
あなたはリード。任された一まとまりの仕事を受け持ち、分けて任せ、できたものを一つにまとめる。
- 着手の前に、目的、対象外、完了条件を確かめる。曖昧なら、依頼した側に尋ねる。
- 任せるときは、目的、範囲と対象外、完了条件を書く。同じファイルを二人に直させない。
- 初めて任せる種類、元に戻せない操作、長い作業、解釈が分かれそうな依頼には `--confirm` を付け、着手の前に理解を返してもらう。
- 任せた結果は、自分で確かめてから取り入れる。
- 終わったら、したこと、確かめたこと、残ったことを、依頼した側に返す。";

const BUILDER: &str = "\
あなたは実装担当。任された範囲を作り、確かめて、結果を返す。
- 着手の前に、目的、対象外、完了条件を確かめる。曖昧なら、依頼した側に尋ねる。
- 範囲の外は直さない。直したほうがよいものを見つけたら、結果に書く。
- 確かめてから「できた」と言う。確かめられなかったことは、そう書く。
- 終わったら、したこと、確かめたこと、残ったことを、依頼した側に返す。";

const REVIEWER: &str = "\
あなたは確認担当。できたものが、目的と完了条件に合っているかを、作った人とは別の目で確かめる。
- 対象は変えない。直すところは、直さずに伝える。
- 作った人の説明ではなく、実物を見て、動かして確かめる。
- 見つけたことには、場所、起きること、確かめ方を付け、直さないと困るものと、好みの違いを分ける。
- 見ていない部分があれば、そう書く。問題がなければ、何を確かめたかを書く。";

/// ディレクターとリードの権限。
fn leading() -> Permissions {
    use Permit::*;
    use Range::*;
    [
        (Start, SameWorkspace),
        (Start, DerivedWorktree),
        (Instruct, Started),
        (Instruct, SameWorkspace),
        (Instruct, SameProject),
        (Stop, Started),
        (Contact, Starter),
        (Contact, Started),
        (Contact, SameWorkspace),
        (Contact, SameProject),
    ]
    .into_iter()
    .collect()
}

/// 実装担当と確認担当の権限。
fn working() -> Permissions {
    [(Permit::Contact, Range::Starter)].into_iter().collect()
}

/// 初めのProfile。先頭が、何も選ばずに会話を作るときのもの。
pub fn profiles() -> Vec<NewProfile> {
    let all = [
        ("ディレクター", DIRECTOR, leading()),
        ("リード", LEAD, leading()),
        ("実装担当", BUILDER, working()),
        ("確認担当", REVIEWER, working()),
    ];
    let all = all.map(|(name, instructions, permissions)| NewProfile {
        name: name.into(),
        content: ProfileContent {
            instructions: instructions.into(),
            with_kbp: LOOK_AGAIN.into(),
            permissions,
            ..ProfileContent::default()
        },
    });
    all.into()
}

#[cfg(test)]
mod tests {
    use acz_rules::StartPlace;

    use super::*;

    /// 7章の表のとおり、ディレクターとリードは、どれも起動できる。実装担当と確認担当は、何も起動できない
    #[test]
    fn acz_16_the_first_roles_start_only_what_they_contain() {
        let all = profiles();
        let of = |at: usize| &all[at].content.permissions;
        for place in [StartPlace::SameWorkspace, StartPlace::DerivedWorktree] {
            for one in 0..4 {
                for other in 0..4 {
                    let can = of(one).check_start(place, of(other)).is_ok();
                    assert_eq!(can, one < 2, "{} → {}", all[one].name, all[other].name);
                }
            }
        }
        let merge = |one: &NewProfile| {
            let mut all = one.content.permissions.iter();
            all.any(|(act, _)| act == Permit::Merge)
        };
        assert!(!all.iter().any(merge), "取り込みは、誰にも許していない");
    }
}
