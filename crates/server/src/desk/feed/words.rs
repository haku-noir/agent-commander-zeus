//! 会話に渡す、決まったことの文。
//!
//! 中身は、届け先の担当とプロバイダで読み直したものだけから作る。送れないものは、参照のほかを書かない。

use acz_rules::{Ruled, Target};
use acz_store::target_ref;

use super::record::Said;

fn what(ruled: Ruled) -> &'static str {
    match ruled {
        Ruled::Answered => "出した問いに、答えが届いた。足りるかは、尋ねた側が決める",
        Ruled::AskedBack => "出した問いに、質問が返ってきた",
        Ruled::Concluded => "問いの答えが確定した",
        Ruled::QuestionWithdrawn => "問いが取り下げられた。答えは来ない",
        Ruled::Accepted => "報告が受け入れられた",
        Ruled::Returned => "報告が差し戻された。作業は、まだ終わっていない",
        Ruled::AcceptanceUndone => "報告の受入が取り消された。作業は、まだ終わっていない",
        Ruled::GoalJudged => "目標の達成について、判断が変わった",
        Ruled::ProposalAccepted => "変更案が採用され、知識に反映された",
        Ruled::ProposalReturned => "変更案が差し戻された。直すか、取り下げる",
        Ruled::ProposalRejected => "変更案が却下された",
        Ruled::ProxyUndone { .. } => {
            "代わりに記録された判断を、本人が取り消した。その判断に頼った作業を見直す"
        }
        Ruled::Other => "動きがあった",
    }
}

/// `title` がなければ、伏せられている
pub(super) fn body(
    target: Target,
    title: Option<&str>,
    ruled: Ruled,
    said: Option<&Said>,
) -> String {
    let reference = target_ref(target);
    let title = title.map_or("（題は伏せられている）".into(), |title| {
        format!("「{title}」")
    });
    let mut text = format!("{}。\n対象：{reference}{title}", what(ruled));
    for (name, one) in said.iter().flat_map(|said| &said.lines) {
        text.push_str(&format!("\n{name}：{one}"));
    }
    if ruled.needs_reason()
        && !said.is_some_and(|said| said.lines.iter().any(|(name, _)| *name == "わけ"))
    {
        text.push_str("\nわけ：（読めない）");
    }
    let show = match target {
        Target::Proposal(_) => "kbp proposal show",
        _ => "wmh show",
    };
    format!("{text}\n今の様子は `{show} {reference}` で読める。")
}

fn product(target: Target) -> &'static str {
    match target {
        Target::Proposal(_) => "KBP",
        _ => "WMH",
    }
}

/// 届けた判断が、相手の記録に残っていない
pub(super) fn vanished(target: Target) -> String {
    format!(
        "{} について前に届けた判断は、{}を控えから戻したため、今の記録に残っていない。その判断に頼った作業を見直す。",
        target_ref(target),
        product(target)
    )
}

/// 待っていた対象が、なくなった
pub(super) fn gone(target: Target) -> String {
    format!(
        "待っていた {} は、{}にない。控えから戻したときに、失われた可能性がある。まだ要るなら、出し直す。",
        target_ref(target),
        product(target)
    )
}

/// 届け先に送れないもの。何が決まったかも書かない
pub(super) fn bare(target: Target) -> String {
    format!("{} について、動きがあった。", target_ref(target))
}
