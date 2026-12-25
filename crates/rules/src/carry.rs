//! 続きに入れる会話の選び方（8章「続き」）。
//!
//! 現在地に反映した位置より後の会話を、原文で渡す。最後の返答は必ず入れる。収まらなければ古い方から省き、省いた
//! 範囲を示す。

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::turn::TurnNo;
use crate::turnset::TurnSet;

/// 上限に余りがあるとき、反映した位置より前の会話を入れてよい量（バイト）。
pub const EARLIER_LIMIT: usize = 8 * 1024;
/// 収まらないときも残す、利用者の入力の1件の長さ（バイト）。
const ASKED_LIMIT: usize = 1024;
/// これより短くしか入らないなら、切って入れずに省く（バイト）。
const WORTH: usize = 512;

/// 話した人。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Speaker {
    User,
    /// ほかの会話、ACZ、WMH、KBP。渡すときの名前を持つ。
    Other(String),
    /// エージェント。プロバイダの名前を持つ。
    Agent(String),
}

/// 一続きの発言。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Utterance {
    pub by: Speaker,
    pub text: String,
    /// 会話の記録での、終わりの位置。入力は記録に位置を持たないので `None`。
    pub seq: Option<i64>,
}

/// 応答したTurnの、会話に関わるもの。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TalkTurn {
    pub no: TurnNo,
    /// 会話の記録での、初めの位置。記録がなければ `None`。
    pub began: Option<i64>,
    /// 入力と返答を、起きた順に。道具の前と後の返答は、分ける。
    pub said: Vec<Utterance>,
    /// 道具を使った回数。中身は渡さない。
    pub tools: usize,
    /// 途中で終わったわけ。
    pub cut: Option<String>,
}

/// 続きの材料。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Talk {
    /// 応答した順。番号の順とは、違うことがある。巻き戻しで取り消したTurnは入れない。
    pub turns: Vec<TalkTurn>,
    /// 現在地に反映した、記録の位置。
    pub reflected: i64,
    /// 宛先に渡さないTurn（[`SwitchCheck::leave_out`](crate::SwitchCheck::leave_out)）。`turns` にあっても渡さない。
    pub withheld: TurnSet,
}

/// 選んだ会話。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Carried {
    pub words: String,
    /// 一部でも渡したTurn。
    pub given: TurnSet,
    /// 渡した発言の数。
    pub count: usize,
    /// そのうち、間を省いたもの。
    pub shortened: usize,
    /// 発言を省いたTurn。
    pub omitted: TurnSet,
    pub omitted_count: usize,
    pub omitted_bytes: usize,
}

struct Piece<'a> {
    turn: &'a TalkTurn,
    said: &'a Utterance,
    /// 現在地に、まだ反映していない。
    fresh: bool,
}

/// 選んだ発言。間を省いたなら、その文を持つ。
type Chosen = BTreeMap<usize, Option<String>>;

impl Talk {
    fn pieces(&self) -> Vec<Piece<'_>> {
        let shown = |turn: &&TalkTurn| !self.withheld.contains(turn.no);
        let turns: Vec<&TalkTurn> = self.turns.iter().filter(shown).collect();
        // 反映した位置は、どのTurnの中か。それより前のTurnは、すべて反映してある
        let at = |turn: &&TalkTurn| turn.began.is_some_and(|began| began <= self.reflected);
        let border = turns.iter().rposition(at);
        let mut pieces = Vec::new();
        for (n, turn) in turns.into_iter().enumerate() {
            let later = |said: &Utterance| said.seq.is_some_and(|seq| seq > self.reflected);
            let some_later = turn.said.iter().any(later);
            for said in &turn.said {
                let fresh = match border {
                    Some(border) if n < border => false,
                    // 入力には位置がない。同じTurnに反映していない返答があれば、一緒に渡す
                    Some(border) if n == border => match said.seq {
                        Some(_) => later(said),
                        None => some_later,
                    },
                    _ => true,
                };
                pieces.push(Piece { turn, said, fresh });
            }
        }
        pieces
    }

    /// 現在地に反映していない会話の量（バイト）。多ければ、現在地の更新を頼む。
    pub fn unreflected(&self) -> usize {
        let pieces = self.pieces();
        let fresh = pieces.iter().filter(|piece| piece.fresh);
        fresh.map(|piece| piece.said.text.len()).sum()
    }
}

/// `limit` バイトまでに収まるように選ぶ。同じ材料からは、いつも同じ文になる。
///
/// 1. 反映していない利用者の入力。いちばん新しいもの、いちばん古いもの、残りの新しい順に、短くして、上限の3分の1まで。
/// 2. 最後の返答。残りに入らなければ、初めと終わりを残す。
/// 3. 反映していない会話を、新しい方から原文で。初めて収まらなかったものは、間を省く。
/// 4. 反映していない会話がすべて入ったら、それより前を、新しい方から [`EARLIER_LIMIT`] まで。
pub fn carry(talk: &Talk, limit: usize) -> Carried {
    let pieces = talk.pieces();
    let mut chosen = Chosen::new();
    let source = Source::new(&pieces);
    let size = |chosen: &Chosen| source.words(chosen).len();

    let asked = |n: &usize| pieces[*n].fresh && pieces[*n].said.by == Speaker::User;
    let mut asked: Vec<usize> = (0..pieces.len()).filter(asked).collect();
    let newest = asked.pop();
    let oldest = (!asked.is_empty()).then(|| asked.remove(0));
    let order = newest.into_iter().chain(oldest);
    // 上限が小さくても、最も新しいものと最も古いものは入るように
    let most = ASKED_LIMIT.min(limit / 8);
    for n in order.chain(asked.into_iter().rev()) {
        let text = &pieces[n].said.text;
        let short = (text.len() > most).then(|| shorten(text, most));
        chosen.insert(n, short);
        if size(&chosen) > limit / 3 {
            chosen.remove(&n);
            break;
        }
    }

    let agent = |piece: &Piece<'_>| matches!(piece.said.by, Speaker::Agent(_));
    if let Some(last) = pieces.iter().rposition(agent) {
        chosen.insert(last, None);
        if size(&chosen) > limit {
            chosen.insert(last, Some(String::new()));
            let room = limit.saturating_sub(size(&chosen));
            chosen.insert(last, Some(shorten(&pieces[last].said.text, room)));
        }
    }

    let mut whole = true;
    for n in (0..pieces.len()).rev().filter(|n| pieces[*n].fresh) {
        let had = chosen.insert(n, None);
        if had == Some(None) || size(&chosen) <= limit {
            continue;
        }
        whole = false;
        // 前に選んだ短い形か、残りに入る長さの、長い方
        chosen.insert(n, Some(String::new()));
        let room = limit.saturating_sub(size(&chosen));
        let had = had.flatten();
        let short = (room >= WORTH).then(|| shorten(&pieces[n].said.text, room));
        match [had, short].into_iter().flatten().max_by_key(String::len) {
            Some(text) => _ = chosen.insert(n, Some(text)),
            None => _ = chosen.remove(&n),
        }
        break;
    }

    let before = size(&chosen);
    for n in (0..pieces.len()).rev().filter(|n| !pieces[*n].fresh) {
        if !whole {
            break;
        }
        if chosen.contains_key(&n) {
            continue;
        }
        chosen.insert(n, None);
        let now = size(&chosen);
        if now > limit || now.saturating_sub(before) > EARLIER_LIMIT {
            chosen.remove(&n);
            break;
        }
    }

    let missing = || (0..pieces.len()).filter(|n| !chosen.contains_key(n));
    let turn_of = |n: usize| pieces[n].turn.no;
    let cut_off = chosen.iter().filter(|(_, short)| short.is_some());
    let shortened: Vec<usize> = cut_off.map(|(n, _)| *n).collect();
    let kept = |n: &usize| chosen[n].as_ref().map_or(0, String::len);
    let cut_bytes = shortened
        .iter()
        .map(|n| pieces[*n].said.text.len().saturating_sub(kept(n)));
    let lost_bytes = missing().map(|n| pieces[n].said.text.len());
    Carried {
        words: source.words(&chosen),
        given: chosen.keys().map(|n| turn_of(*n)).collect(),
        count: chosen.len(),
        shortened: shortened.len(),
        omitted: missing().map(turn_of).collect(),
        omitted_count: missing().count(),
        omitted_bytes: lost_bytes.chain(cut_bytes).sum(),
    }
}

/// 文にする元。選び直すたびに全部の会話をたどらなくてよいように、数えたものを持つ。
struct Source<'a> {
    pieces: &'a [Piece<'a>],
    turns: TurnSet,
    /// 応答した順と、番号の順が同じ。
    in_order: bool,
    /// それぞれの発言より前の、発言の量（バイト）。
    before: Vec<usize>,
    /// それぞれの発言の後の、次のTurnの初めの発言。
    next: Vec<usize>,
}

impl<'a> Source<'a> {
    fn new(pieces: &'a [Piece<'a>]) -> Self {
        let sizes = pieces.iter().map(|piece| piece.said.text.len());
        let mut before: Vec<usize> = Vec::from([0]);
        before.extend(sizes.scan(0, |sum, size| {
            *sum += size;
            Some(*sum)
        }));
        let mut next: Vec<usize> = (1..=pieces.len()).collect();
        for n in (1..pieces.len()).rev() {
            if pieces[n - 1].turn.no == pieces[n].turn.no {
                next[n - 1] = next[n];
            }
        }
        Self {
            pieces,
            turns: pieces.iter().map(|piece| piece.turn.no).collect(),
            in_order: pieces.is_sorted_by_key(|piece| piece.turn.no),
            before,
            next,
        }
    }

    /// 選んだ発言と、間で省いた範囲を、起きた順に並べる。
    fn words(&self, chosen: &Chosen) -> String {
        let mut out = String::new();
        let mut done = 0;
        let mut all = chosen.iter().peekable();
        while let Some((n, short)) = all.next() {
            self.tell_gap(&mut out, done, *n);
            done = n + 1;
            let Piece { turn, said, .. } = &self.pieces[*n];
            let by = match &said.by {
                Speaker::User => "利用者",
                Speaker::Other(name) | Speaker::Agent(name) => name,
            };
            let (no, text) = (turn.no.0, short.as_ref().unwrap_or(&said.text));
            out.push_str(&format!("[Turn {no} {by}]\n{text}\n"));

            // Turnの終わりに、そのTurnのことを添える。渡したものがあるTurnだけ
            let end = self.next[*n];
            let more = all.peek().is_some_and(|(next, _)| **next < end);
            if more || (turn.tools == 0 && turn.cut.is_none()) {
                continue;
            }
            self.tell_gap(&mut out, done, end);
            done = end;
            if turn.tools > 0 {
                let tools = turn.tools;
                out.push_str(&format!(
                    "（Turn {no} は、道具を{tools}回使った。中身は省いた）\n"
                ));
            }
            if let Some(why) = &turn.cut {
                out.push_str(&format!("（Turn {no} は、途中で終わった：{why}）\n"));
            }
        }
        self.tell_gap(&mut out, done, self.pieces.len());
        out
    }

    /// `from` から `to` の前までの発言を省いたと書く。
    fn tell_gap(&self, out: &mut String, from: usize, to: usize) {
        if from >= to {
            return;
        }
        let no = |n: usize| self.pieces[n].turn.no;
        let turns = match self.in_order {
            true => self.turns.within(no(from), no(to - 1)),
            false => (from..to).map(no).collect(),
        };
        let (turns, count) = (turn_words(&turns), to - from);
        let bytes = self.before[to] - self.before[from];
        out.push_str(&format!(
            "（{turns} の発言{count}件、{bytes}バイトを省いた）\n"
        ));
    }
}

/// `Turn 2〜5、8` の形。飛び飛びに多ければ、両端と数にする。
pub fn turn_words(turns: &TurnSet) -> String {
    const MOST: usize = 8;
    let ranges = turns.ranges();
    if let [(first, _), .., (_, last)] = ranges
        && ranges.len() > MOST
    {
        return format!(
            "Turn {}〜{} のうち{}回",
            first.0,
            last.0,
            turns.iter().count()
        );
    }
    let ranges = ranges.iter().map(|(first, last)| match first == last {
        true => format!("{}", first.0),
        false => format!("{}〜{}", first.0, last.0),
    });
    format!("Turn {}", ranges.collect::<Vec<_>>().join("、"))
}

/// 初めと終わりを残し、間を省いたことを書いて、`limit` バイトまでにする。文字の途中では切らない。
/// 省いたと書く分も入らなければ、入るだけの初めを返す。
pub fn shorten(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.into();
    }
    let mark = |bytes: usize| format!("\n（ここで{bytes}バイトを省いた）\n");
    let Some(room) = limit.checked_sub(mark(text.len()).len()) else {
        return text[..before(text, limit)].into();
    };
    let head = before(text, room / 2);
    let tail = after(text, text.len() - (room - room / 2));
    format!("{}{}{}", &text[..head], mark(tail - head), &text[tail..])
}

/// 前の文字に付いて、一つの文字に見えるもの。間で切ると、別の文字になる。
fn joins(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036F}' | '\u{200D}' | '\u{3099}' | '\u{309A}' | '\u{FE00}'..='\u{FE0F}'
        | '\u{1F3FB}'..='\u{1F3FF}')
}

fn splits(text: &str, at: usize) -> bool {
    let next = text[at..].chars().next();
    let last = text[..at].chars().next_back();
    next.is_some_and(joins) || last == Some('\u{200D}')
}

/// `at` か、それより前の、切ってよい所。
fn before(text: &str, at: usize) -> usize {
    let mut at = text.floor_char_boundary(at);
    while at > 0 && splits(text, at) {
        at = text.floor_char_boundary(at - 1);
    }
    at
}

/// `at` か、それより後の、切ってよい所。
fn after(text: &str, at: usize) -> usize {
    let mut at = text.ceil_char_boundary(at);
    while at < text.len() && splits(text, at) {
        at = text.ceil_char_boundary(at + 1);
    }
    at
}
