//! 相手が控えから戻ったのに、消したことをまだ読めていない間は、その製品から写した文と題を渡さない（docs/DETAIL.md 11章「値の読み
//! 直し」）。消したはずの文かもしれない。会話は止めず、取得できないものとして、参照だけを伝える。

use acz_rules::{Speaker, Talk, Task};
use acz_store::{GivenItem, How, InputText};

use super::peers::Product;
use super::sources::{Read, Unread};

/// 一覧に残す、渡さなかったわけ。
const WHY: &str = "unchecked";

/// 渡さない文の代わり。
pub fn instead(product: Product) -> String {
    format!(
        "取得できない。{}が控えから戻った後の、消されたものの確かめが、まだ終わっていない",
        product.shown()
    )
}

/// 届いた知らせの文を置き換える。渡さなかったものを返す。
pub fn inputs(held: &[Product], all: &mut [InputText]) -> Vec<GivenItem> {
    let mut omitted = vec![];
    for input in all {
        let Some(product) = held.iter().find(|one| one.name() == input.kind) else {
            continue;
        };
        let origin = input.origin.clone().unwrap_or_default();
        input.body = Some(format!(
            "{origin}\n{}。要るなら、後で開く。",
            instead(*product)
        ));
        let mut item = GivenItem::new(How::Omitted);
        item.section = Some("outside".into());
        item.reference = input.origin.clone();
        item.reason = Some(WHY.into());
        omitted.push(item);
    }
    omitted
}

/// 渡し直す会話の中の、前に届いた知らせの文を置き換える。
pub fn talk(held: &[Product], talk: &mut Talk) {
    let said = talk.turns.iter_mut().flat_map(|turn| &mut turn.said);
    for one in said {
        let from =
            |product: &&Product| matches!(&one.by, Speaker::Other(name) if name == product.shown());
        if let Some(product) = held.iter().find(from) {
            one.text = instead(*product);
        }
    }
}

/// Taskを読めなかったときは、前に渡した題が入っている。
pub fn task(held: &[Product], read: &mut Result<Read<Task>, Unread<Task>>) {
    if let Err(Unread {
        last: Some(last), ..
    }) = read
        && held.contains(&Product::Wmh)
    {
        last.what.title = instead(Product::Wmh);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acz_rules::{TalkTurn, TurnNo, Utterance};
    use acz_store::Checked;

    /// 渡し直すときも、その製品からの知らせだけを置き換える
    #[test]
    fn only_what_came_from_the_restored_product_is_held() {
        let said = [
            Speaker::User,
            Speaker::Other("WMH".into()),
            Speaker::Other("KBP".into()),
            Speaker::Agent("エージェント".into()),
        ];
        let said = said.map(|by| Utterance {
            by,
            text: "元の文".into(),
            seq: None,
        });
        let mut before = Talk {
            turns: vec![TalkTurn {
                no: TurnNo(1),
                began: None,
                said: said.to_vec(),
                tools: 0,
                cut: None,
            }],
            ..Talk::default()
        };
        talk(&[Product::Wmh], &mut before);
        let kept: Vec<bool> = before.turns[0]
            .said
            .iter()
            .map(|one| one.text == "元の文")
            .collect();
        assert_eq!(kept, [true, false, true, true]);
    }

    /// 今読めたTaskの題は、そのまま渡す。前に渡した題だけを置き換える
    #[test]
    fn only_a_remembered_title_is_held() {
        let read = || Read {
            what: Task {
                reference: "wmh:task/1".into(),
                title: "元の題".into(),
                parts: vec![],
                unchecked: None,
            },
            value: Checked::default(),
        };
        let last = || {
            Err(Unread {
                why: "読めない".into(),
                last: Some(Box::new(read())),
            })
        };
        for (held, mut one, kept) in [
            (Product::Wmh, last(), false),
            (Product::Kbp, last(), true),
            (Product::Wmh, Ok(read()), true),
        ] {
            task(&[held], &mut one);
            let title = match &one {
                Ok(read) => &read.what.title,
                Err(unread) => &unread.last.as_ref().unwrap().what.title,
            };
            assert_eq!(title == "元の題", kept, "{held:?}");
        }
    }
}
