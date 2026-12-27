//! 消す文字列と、文章の中でそれを探して置き換えること。
//!
//! JSONの中では、同じ文字列が `\"` や `\u3042` の形でも書かれる。JSONの中に、JSONの文字列が入ることもある。
//! そこで、書かれたままの文章と、エスケープを読み解いた文章の両方で探す。置き換えるのは、いつも
//! エスケープの切れ目までなので、JSONの形は壊れない。

use std::fmt;
use std::ops::Range;

use memchr::memmem;
use unicode_normalization::UnicodeNormalization;

use crate::reapply::{SHORT_SIGN, SIGN};

/// エスケープを読み解く深さ。JSONの文字列の中の、JSONの文字列の中まで
const DEPTH: usize = 3;
/// これより短い文字列は、多くの所に当たるので、件数を見たうえで選んでもらう
const SHORT: usize = 4;
/// 数字だけの文字列は、時間や大きさにも当たるので、これより短ければ、短いものとして扱う
const SHORT_DIGITS: usize = 8;

/// 列の形
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Shape {
    /// JSONでなければならない
    pub(crate) json: bool,
    /// JSONの項目の名前のうち、ACZが決めたもの。変えると読めなくなるので、消さない
    pub(crate) own: Own,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Own {
    /// ない。すべて、外から来たもの
    #[default]
    None,
    /// いちばん外側だけ。中には、道具の引数などが入る
    Top,
    All,
}

impl From<bool> for Shape {
    fn from(json: bool) -> Self {
        let own = Own::None;
        Self { json, own }
    }
}

/// 消す文字列。書き出せず、捨てると中身を上書きする
pub struct Secrets(Vec<Vec<u8>>, Given);

/// 渡された形について、覚えておくこと
#[derive(Clone, Copy, Default)]
struct Given {
    /// 終わりの改行を取り除いた
    trimmed: bool,
}

/// 一部だけでも、もとの文字列が分かる長さ
const PART: usize = 8;

/// 使えない文字列
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("空白だけか、1文字の文字列は消せない")]
pub struct TooPlain;

impl Drop for Secrets {
    fn drop(&mut self) {
        self.0.iter_mut().for_each(wipe);
    }
}

/// 読まれないと分かっている書き込みを、省かせない
fn wipe(bytes: &mut Vec<u8>) {
    bytes.fill(0);
    std::hint::black_box(bytes.as_slice());
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secrets({}件)", self.0.len())
    }
}

impl Secrets {
    pub fn new(all: impl IntoIterator<Item = String>) -> Result<Self, TooPlain> {
        // 標準入力から渡すと、終わりに改行が付く。複数行の鍵は、保存した所によって改行が違う
        let mut given = Given::default();
        let mut forms = vec![];
        for one in all {
            let mut one = one.into_bytes();
            while one.last().is_some_and(|last| b"\r\n".contains(last)) {
                one.pop();
                given.trimmed = true;
            }
            if one.contains(&b'\n') {
                let plain: Vec<u8> = one
                    .iter()
                    .enumerate()
                    .filter(|(at, byte)| **byte != b'\r' || one.get(at + 1) != Some(&b'\n'))
                    .map(|(_, byte)| *byte)
                    .collect();
                let returned = plain.iter().flat_map(|byte| match byte {
                    b'\n' => vec![b'\r', b'\n'],
                    byte => vec![*byte],
                });
                forms.push(returned.collect());
                forms.push(plain);
            }
            forms.push(one);
        }
        // 濁点やアクセントを、文字とまとめた形と、分けた形のどちらで書かれていても見つける
        let other = |one: &Vec<u8>| {
            let text = std::str::from_utf8(one).expect("元は文字列");
            [text.nfc().collect::<String>(), text.nfd().collect()].map(String::into_bytes)
        };
        let others: Vec<_> = forms.iter().flat_map(other).collect();
        let mut made = Self::of(forms.into_iter().chain(others));
        made.1 = given;
        let plain = |one: &Vec<u8>| {
            let text = std::str::from_utf8(one).expect("元は文字列");
            text.trim().is_empty() || text.chars().nth(1).is_none()
        };
        if made.0.is_empty() || made.0.iter().any(plain) {
            return Err(TooPlain);
        }
        Ok(made)
    }

    /// 長いものを先に。短いものが、長いものの一部でも、長い方で消す
    fn of(all: impl Iterator<Item = Vec<u8>>) -> Self {
        let mut all: Vec<Vec<u8>> = all.collect();
        all.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        all.dedup();
        Self(all, Given::default())
    }

    /// 終わりの改行を取り除いた。渡した人に知らせる
    pub fn trimmed(&self) -> bool {
        self.1.trimmed
    }

    fn texts(&self) -> impl Iterator<Item = &str> {
        self.0
            .iter()
            .map(|one| std::str::from_utf8(one).expect("元は文字列"))
    }

    /// `text` に、文字列か、その続いた一部（[`PART`] 文字）が入っているか。大文字と小文字、濁点などの書き方の違いも見る。
    /// ほかへ渡す文に、混ざっていないかを確かめる
    pub fn touches(&self, text: &str) -> bool {
        let plain = |text: &str| -> Vec<char> {
            text.nfc()
                .flat_map(char::to_lowercase)
                .filter(|one| *one != '\r')
                .collect()
        };
        let text = plain(text);
        self.texts().any(|word| {
            let mut word = plain(word);
            let part = word.len().min(PART);
            let found = word
                .windows(part)
                .any(|part| text.windows(part.len()).any(|one| one == part));
            word.fill('\0');
            std::hint::black_box(word.as_slice());
            found
        })
    }

    /// 件数を見たうえで選んでもらうほど、短いものがあるか
    pub fn short(&self) -> bool {
        let digits =
            |one: &str| one.len() < SHORT_DIGITS && one.bytes().all(|b| b.is_ascii_digit());
        self.texts()
            .any(|one| one.chars().nth(SHORT - 1).is_none() || digits(one))
    }

    /// 番号や照合値と、偶然に重なり得るか
    pub(crate) fn like_a_number(&self) -> bool {
        self.0
            .iter()
            .any(|one| one.len() < 8 && one.iter().all(u8::is_ascii_alphanumeric))
    }

    /// 場所の照合キーの中で探すときの形。大文字と小文字、区切りの違いをそろえる
    pub(crate) fn keyed(&self) -> Self {
        let keys = self.texts().map(acz_os_platform::workspace_path_key);
        let keys = keys.filter(|key| key.chars().nth(1).is_some());
        Self::of(self.0.iter().cloned().chain(keys.map(String::into_bytes)))
    }

    /// 文字列として書いたままと、エスケープした形のバイト列。文章として読めないファイルの中で探す
    pub(crate) fn raw_forms(&self) -> Self {
        let mut all = vec![];
        for one in self.texts() {
            let inside = |text: &str| {
                let quoted = serde_json::Value::from(text).to_string();
                quoted[1..quoted.len() - 1].to_owned()
            };
            let once = inside(one);
            let ascii = |upper: bool| -> String {
                let mut out = String::new();
                for c in once.chars() {
                    if c.is_ascii() {
                        out.push(c);
                        continue;
                    }
                    for unit in c.encode_utf16(&mut [0; 2]) {
                        out += &if upper {
                            format!("\\u{unit:04X}")
                        } else {
                            format!("\\u{unit:04x}")
                        };
                    }
                }
                out
            };
            all.extend([one.as_bytes().to_vec(), inside(&once).into_bytes()]);
            all.extend([ascii(false).into_bytes(), ascii(true).into_bytes()]);
            all.push(one.encode_utf16().flat_map(u16::to_le_bytes).collect());
            all.push(one.encode_utf16().flat_map(u16::to_be_bytes).collect());
            all.push(once.into_bytes());
        }
        Self::of(all.into_iter())
    }

    pub(crate) fn longest(&self) -> usize {
        self.0.first().map_or(0, Vec::len)
    }

    pub(crate) fn in_bytes(&self, bytes: &[u8]) -> bool {
        self.0.iter().any(|one| memmem::find(bytes, one).is_some())
    }

    /// 書かれたままで当たる所
    fn plain(&self, text: &str) -> Vec<Range<usize>> {
        let mut found = vec![];
        for one in &self.0 {
            let at = memmem::find_iter(text.as_bytes(), one);
            found.extend(at.map(|at| at..at + one.len()));
        }
        found
    }

    /// エスケープを読み解いても当たる所。`json` なら、書かれたままの切れ目もそろえる
    fn deep(&self, text: &str, json: bool) -> Vec<Range<usize>> {
        let mut found = vec![];
        let mut layers: Vec<Vec<Escape>> = vec![];
        let mut now = text.to_owned();
        for depth in 0..=DEPTH {
            let hits = self.plain(&now);
            let last = depth == DEPTH || !now.contains('\\');
            let escapes = if last && (hits.is_empty() || !now.contains('\\')) {
                vec![]
            } else {
                escapes(&now)
            };
            for mut hit in hits {
                if depth > 0 || json {
                    hit = widened(&escapes, hit);
                }
                for layer in layers.iter().rev() {
                    hit = source(layer, hit);
                }
                found.push(hit);
            }
            if last || escapes.is_empty() {
                break;
            }
            now = decoded(&now, &escapes);
            layers.push(escapes);
        }
        found
    }

    /// 文章の終わりと次の文章の初めに、一つの文字列が分かれていれば、それぞれの長さ
    fn split(&self, head: &str, tail: &str) -> (usize, usize) {
        let mut most = (0, 0);
        for one in self.texts() {
            for (at, _) in one.char_indices().skip(1) {
                let (first, rest) = one.split_at(at);
                if head.ends_with(first) {
                    most.0 = most.0.max(first.len());
                }
                if tail.starts_with(rest) {
                    most.1 = most.1.max(rest.len());
                }
            }
        }
        most
    }

    /// 当たる数
    pub(crate) fn count(&self, text: &str, shape: impl Into<Shape>) -> u64 {
        self.edits(text, shape.into()).len() as u64
    }

    /// 当たる所の並び。同じ文章で、これが同じなら、同じ文字列
    pub(crate) fn spots(&self, text: &str, shape: impl Into<Shape>) -> Vec<Range<usize>> {
        let edits = self.edits(text, shape.into()).into_iter();
        edits.map(|edit| edit.at).collect()
    }

    /// ACZが決めた項目の名前に当たる数。消さないので、別に示す
    pub(crate) fn count_own(&self, text: &str, shape: Shape) -> u64 {
        let all = tokens(text);
        let own = all.iter().filter(|token| token.is_own(text, shape.own));
        own.map(|token| self.plain(&text[token.at.clone()]).len() as u64)
            .sum()
    }

    /// 場所の名前の中で当たる所。照合キーと同じように、大文字と小文字、区切りの違いを見ない。
    /// [`Self::keyed`] で作ったものに使う
    pub(crate) fn in_path(&self, path: &str) -> Vec<Range<usize>> {
        let mut found = self.plain(path);
        // 照合キーが大文字と小文字を分けるOSでは、書かれたままで足りる
        if acz_os_platform::workspace_path_key("A") == "a" {
            let (mut folded, mut from) = (String::new(), vec![]);
            for (at, c) in path.char_indices() {
                let c = if c == '\\' { '/' } else { c };
                let before = folded.len();
                folded.extend(c.to_lowercase());
                let whole = at..at + path[at..].chars().next().map_or(1, char::len_utf8);
                from.resize(from.len() + folded.len() - before, whole);
            }
            let hits = self.plain(&folded).into_iter();
            found.extend(hits.map(|hit| from[hit.start].start..from[hit.end - 1].end));
        }
        merged(found)
    }

    /// 場所の名前を置き換えた候補
    pub(crate) fn erased_path(&self, path: &str) -> Vec<String> {
        let mut all = vec![];
        for sign in self.signs() {
            let mut now = path.to_owned();
            for _ in 0..100 {
                let hits = self.in_path(&now);
                if hits.is_empty() {
                    all.push(now);
                    break;
                }
                let how = How::Text;
                let edits: Vec<_> = hits.into_iter().map(|at| Edit { at, how }).collect();
                now = applied(&now, &edits, sign);
            }
        }
        all
    }

    /// 初めに当たる所
    pub(crate) fn first(&self, text: &str) -> Option<usize> {
        let edits = self.edits(text, false.into());
        edits.first().map(|edit| edit.at.start)
    }

    fn edits(&self, text: &str, shape: Shape) -> Vec<Edit> {
        if shape.json || is_json(text) {
            let edits = self.in_json(text, shape.own);
            if shape.json || shape.own != Own::None || !edits.is_empty() {
                return edits;
            }
        }
        merged(self.deep(text, false))
            .into_iter()
            .map(|at| Edit { at, how: How::Text })
            .collect()
    }

    fn in_json(&self, text: &str, own: Own) -> Vec<Edit> {
        // 項目の境目をまたぐ文字列は、それぞれの項目の中の分を消す
        let across = merged(self.plain(text));
        let mut edits = vec![];
        for token in tokens(text) {
            if token.is_own(text, own) {
                continue;
            }
            let inside = token.at.clone();
            let mut found: Vec<_> = across
                .iter()
                .map(|one| one.start.max(inside.start)..one.end.min(inside.end))
                .filter(|one| one.start < one.end)
                .collect();
            if token.number {
                if !found.is_empty() {
                    let how = How::Number;
                    edits.push(Edit { at: inside, how });
                }
                continue;
            }
            let part = &text[inside.clone()];
            if !found.is_empty() {
                let escapes = escapes(part);
                for one in &mut found {
                    let here = one.start - inside.start..one.end - inside.start;
                    *one = widened(&escapes, here);
                }
            }
            found.extend(self.deep(part, true));
            let how = if token.key { How::Key } else { How::Text };
            edits.extend(merged(found).into_iter().map(|at| Edit {
                at: at.start + inside.start..at.end + inside.start,
                how,
            }));
        }
        edits
    }

    /// 置く文字の候補。先のものから試す。置く文字そのものが、消す文字列を含むものは使わない
    fn signs(&self) -> impl Iterator<Item = &'static str> {
        let all = [SIGN, SHORT_SIGN, ""].into_iter();
        all.filter(|sign| !self.in_bytes(sign.as_bytes()))
    }

    /// 置き換えた文章の候補。先のものから試す。なければ、消す文字列はない。
    /// 置き換えた後の並びが、また消す文字列になることがあるので、なくなるまで行う
    pub(crate) fn erased(&self, text: &str, shape: impl Into<Shape>) -> Vec<String> {
        let shape = shape.into();
        if self.edits(text, shape).is_empty() {
            return vec![];
        }
        let mut all = vec![];
        for sign in self.signs() {
            let mut now = text.to_owned();
            // 一回ごとに短くなるか、当たる数が減るので、いつかは終わる。念のため、上限を置く
            for _ in 0..100 {
                let edits = self.edits(&now, shape);
                if edits.is_empty() {
                    all.push(now);
                    break;
                }
                now = applied(&now, &edits, sign);
            }
        }
        all
    }

    /// 示してよい形。場所の名前に使う
    pub fn masked(&self, text: &str) -> String {
        let mut all = self.erased(text, false).into_iter();
        all.next().unwrap_or_else(|| {
            if self.edits(text, false.into()).is_empty() {
                text.to_owned()
            } else {
                String::new()
            }
        })
    }

    /// 続いた文章を、つないで探す。境目にまたがる分だけを、文章ごとに返す
    pub(crate) fn across(&self, texts: &[&str]) -> Vec<Vec<Range<usize>>> {
        let whole = texts.concat();
        let mut found = vec![vec![]; texts.len()];
        for hit in merged(self.deep(&whole, false)) {
            let mut start = 0;
            let mut parts = vec![];
            for (n, text) in texts.iter().enumerate() {
                let (from, to) = (hit.start.max(start), hit.end.min(start + text.len()));
                if from < to {
                    parts.push((n, from - start..to - start));
                }
                start += text.len();
            }
            if parts.len() > 1 {
                parts.into_iter().for_each(|(n, at)| found[n].push(at));
            }
        }
        found
    }

    /// 決めた所を置き換えた候補
    pub(crate) fn replaced(&self, text: &str, at: &[Range<usize>]) -> Vec<String> {
        let edits: Vec<_> = at
            .iter()
            .map(|at| Edit {
                at: at.clone(),
                how: How::Text,
            })
            .collect();
        self.signs()
            .map(|sign| applied(text, &edits, sign))
            .collect()
    }

    /// 全文の失われた結果の、先頭と末尾。切れ目に一部だけ残っていても消す
    pub(crate) fn edges(&self, head: &str, tail: &str) -> Option<(String, String)> {
        let first = |text: &str| self.erased(text, false).into_iter().next_back();
        let (cut, skip) = self.split(head, tail);
        let (head_left, tail_left) = (&head[..head.len() - cut], &tail[skip..]);
        let new = (
            first(head_left).unwrap_or_else(|| head_left.to_owned()),
            first(tail_left).unwrap_or_else(|| tail_left.to_owned()),
        );
        (new.0 != head || new.1 != tail).then_some(new)
    }
}

struct Edit {
    at: Range<usize>,
    how: How,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    Text,
    /// JSONの項目の名前。二つ目からは番号を付けて、同じ名前にしない
    Key,
    /// JSONの数値。置く文字は、文字列にする
    Number,
}

fn applied(text: &str, edits: &[Edit], sign: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut from, mut keys) = (0, 0);
    for edit in edits {
        out += &text[from..edit.at.start];
        match edit.how {
            How::Text => out += sign,
            How::Number => out += &format!("\"{sign}\""),
            How::Key => {
                keys += 1;
                out += sign;
                if keys > 1 {
                    out += &keys.to_string();
                }
            }
        }
        from = edit.at.end;
    }
    out + &text[from..]
}

/// 重なりと隣り合いを一つにし、前から並べる
fn merged(mut all: Vec<Range<usize>>) -> Vec<Range<usize>> {
    all.sort_by_key(|one| (one.start, one.end));
    let mut found: Vec<Range<usize>> = vec![];
    for one in all {
        match found.last_mut() {
            Some(last) if one.start < last.end => last.end = last.end.max(one.end),
            _ => found.push(one),
        }
    }
    found
}

/// 一つのエスケープ。元の文章の中の所と、読み解いた文章の中の所
struct Escape {
    from: Range<usize>,
    to: Range<usize>,
    is: char,
}

fn escapes(text: &str) -> Vec<Escape> {
    let bytes = text.as_bytes();
    let mut found = vec![];
    let (mut at, mut shift) = (0, 0);
    while let Some(next) = memchr::memchr(b'\\', &bytes[at..]) {
        let start = at + next;
        let unit = |from: usize| {
            let digits = text.get(from..from + 6)?.strip_prefix("\\u")?;
            let plain = digits.bytes().all(|b| b.is_ascii_hexdigit());
            u16::from_str_radix(digits, 16).ok().filter(|_| plain)
        };
        let simple = |is| Some((is, 2));
        let read = match bytes.get(start + 1) {
            Some(b'"') => simple('"'),
            Some(b'\\') => simple('\\'),
            Some(b'/') => simple('/'),
            Some(b'b') => simple('\u{8}'),
            Some(b'f') => simple('\u{c}'),
            Some(b'n') => simple('\n'),
            Some(b'r') => simple('\r'),
            Some(b't') => simple('\t'),
            Some(b'u') => unit(start).and_then(|first| {
                let one = char::from_u32(u32::from(first)).map(|is| (is, 6));
                one.or_else(|| {
                    let pair = [first, unit(start + 6)?];
                    let is = char::decode_utf16(pair).next()?.ok()?;
                    Some((is, 12))
                })
            }),
            _ => None,
        };
        let Some((is, size)) = read else {
            at = start + 1;
            continue;
        };
        let to = start - shift;
        found.push(Escape {
            from: start..start + size,
            to: to..to + is.len_utf8(),
            is,
        });
        shift += size - is.len_utf8();
        at = start + size;
    }
    found
}

fn decoded(text: &str, escapes: &[Escape]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for escape in escapes {
        out += &text[from..escape.from.start];
        out.push(escape.is);
        from = escape.from.end;
    }
    out + &text[from..]
}

/// 読み解いた文章の中の所を、元の文章の中の所に直す
fn source(escapes: &[Escape], at: Range<usize>) -> Range<usize> {
    let place = |one: usize| {
        let next = escapes.partition_point(|escape| escape.to.start <= one);
        match next.checked_sub(1).map(|last| &escapes[last]) {
            None => one..one + 1,
            Some(escape) if one < escape.to.end => escape.from.clone(),
            Some(escape) => {
                let start = escape.from.end + (one - escape.to.end);
                start..start + 1
            }
        }
    };
    place(at.start).start..place(at.end - 1).end
}

/// エスケープの途中で切れないように広げる
fn widened(escapes: &[Escape], at: Range<usize>) -> Range<usize> {
    let around = |one: usize| {
        let next = escapes.partition_point(|escape| escape.from.start < one);
        let escape = &escapes[next.checked_sub(1)?].from;
        (one < escape.end).then_some(escape)
    };
    let start = around(at.start).map_or(at.start, |escape| escape.start);
    let end = around(at.end).map_or(at.end, |escape| escape.end);
    start..end
}

struct Token {
    /// 文字列なら、引用符の中だけ
    at: Range<usize>,
    key: bool,
    number: bool,
    /// 囲んでいるオブジェクトと並びの数
    depth: usize,
}

impl Token {
    /// ACZが決めた項目の名前か。英小文字と `_` だけの、短い名前にしてある。そう見えないものは、利用者や
    /// 道具から来たものなので、消す
    fn is_own(&self, text: &str, own: Own) -> bool {
        let name = &text[self.at.clone()];
        let plain = |byte: u8| byte.is_ascii_lowercase() || byte == b'_';
        self.key
            && (own == Own::All || (own == Own::Top && self.depth == 1))
            && name.len() <= 32
            && name.bytes().all(plain)
    }
}

/// JSONの中の、文字列と数値。形が正しいことは、確かめてある
fn tokens(text: &str) -> Vec<Token> {
    let bytes = text.as_bytes();
    let mut found = vec![];
    let (mut at, mut depth) = (0, 0_usize);
    while at < bytes.len() {
        let start = at;
        match bytes[at] {
            b'"' => {
                at += 1;
                while at < bytes.len() && bytes[at] != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                let rest = bytes.get(at + 1..).unwrap_or_default();
                let next = rest.iter().find(|byte| !byte.is_ascii_whitespace());
                found.push(Token {
                    at: start + 1..at.min(bytes.len()),
                    key: next == Some(&b':'),
                    number: false,
                    depth,
                });
                at += 1;
            }
            b'-' | b'0'..=b'9' => {
                let inside = |byte: &u8| b"+-.eE0123456789".contains(byte);
                at += bytes[at..].iter().take_while(|byte| inside(byte)).count();
                found.push(Token {
                    at: start..at,
                    key: false,
                    number: true,
                    depth,
                });
            }
            byte => {
                match byte {
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                at += 1;
            }
        }
    }
    found
}

/// 文章の列に入った、JSONのオブジェクトか並びか
fn is_json(text: &str) -> bool {
    text.trim_start().starts_with(['{', '['])
        && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::{Value, json};

    use super::*;

    fn secrets(all: &[&str]) -> Secrets {
        Secrets::new(all.iter().map(|one| (*one).to_owned())).unwrap()
    }

    fn first(all: &[&str], text: &str, json: bool) -> String {
        secrets(all).erased(text, json).remove(0)
    }

    #[test]
    fn a_part_of_the_word_is_found_in_a_reason() {
        let word = secrets(&["Hidden-Word-77 が"]);
        for text in ["hidden-word-77 が", "x HIDDEN-WO x", "en-word-7"] {
            assert!(word.touches(text), "{text}");
        }
        assert!(!word.touches("hidden な文字列を貼った"));
        // 濁点を、分けて書いても見つける。短い文字列は、全体が入っているときだけ
        assert!(secrets(&["ガ1"]).touches("カ\u{3099}1"));
        assert!(!secrets(&["abc"]).touches("ab c"));
    }

    #[test]
    fn plain_strings_are_refused_and_short_ones_are_told() {
        for bad in ["", " ", " \n ", "a", "鍵"] {
            assert!(Secrets::new([bad.to_owned()]).is_err(), "{bad:?}");
        }
        assert!(Secrets::new([]).is_err());
        assert!(secrets(&["田中"]).short() && secrets(&["long one", "abc"]).short());
        assert!(!secrets(&["abcd"]).short());
        assert!(secrets(&["ABC123"]).like_a_number() && !secrets(&["ab-12"]).like_a_number());
    }

    /// 誤りの文やログに、中身が出ない
    #[test]
    fn the_strings_are_never_shown() {
        assert_eq!(
            format!("{:?}", secrets(&["hunter22", "pass"])),
            "Secrets(2件)"
        );
        let mut bytes = b"hunter22".to_vec();
        wipe(&mut bytes);
        assert_eq!(bytes, [0; 8]);
    }

    #[test]
    fn every_way_to_write_it_in_json_is_found() {
        let secret = "a\"b\\c/\u{3042}\u{1F511}";
        let inner = json!({ "k": secret }).to_string();
        let cases = [
            json!({ "x": secret }).to_string(),
            json!({ secret: 1 }).to_string(),
            json!([["y", { "z": format!("前{secret}後") }]]).to_string(),
            // JSONの文字列の中の、JSONの文字列
            json!({ "arguments": inner }).to_string(),
            json!({ "arguments": json!({ "again": inner }).to_string() }).to_string(),
            r#"{"x":"a\u0022b\u005cc\/\u3042\ud83d\udd11"}"#.to_owned(),
            r#"{"x":"a\"b\\c/\u3042\uD83D\uDD11"}"#.to_owned(),
        ];
        for text in cases {
            let new = first(&[secret], &text, true);
            assert!(new.contains(SIGN), "{new}");
            assert!(!secrets(&[secret]).raw_forms().in_bytes(new.as_bytes()));
            serde_json::from_str::<Value>(&new).unwrap_or_else(|_| panic!("{new}"));
        }
        // ほかの所は、書き方も変えない
        let odd = "{ \"n\" : 1.50e3,\t\"s\":\"\\u3042 hunter22\" }";
        assert_eq!(
            first(&["hunter22"], odd, true),
            "{ \"n\" : 1.50e3,\t\"s\":\"\\u3042 ［消去］\" }"
        );
    }

    #[test]
    fn a_json_stays_whole_wherever_it_hits() {
        // `\n` の途中、数値、項目の境目、同じになる項目の名前
        for (secret, text, wanted) in [
            ("nabc", r#"{"x":"1\nabc2"}"#, r#"{"x":"1［消去］2"}"#),
            ("12345", r#"{"pin":9123456}"#, r#"{"pin":"［消去］"}"#),
            (
                r#"key":"abc""#,
                r#"{"key":"abc","z":1}"#,
                r#"{"［消去］":"［消去］","z":1}"#,
            ),
            (
                "pass",
                r#"{"pass":1,"apass":2}"#,
                r#"{"［消去］":1,"a［消去］2":2}"#,
            ),
        ] {
            assert_eq!(first(&[secret], text, true), wanted);
        }
    }

    /// 終わりの改行は取り除く。中の改行は、CRLFとLFのどちらで書かれていても見つける
    #[test]
    fn line_ends_do_not_hide_it() {
        let all = secrets(&["key-1\r\n"]);
        assert!(all.trimmed() && all.count("a key-1 b", false) == 1);
        assert!(!secrets(&["key-1"]).trimmed());
        assert!(Secrets::new(["a\n".to_owned()]).is_err());
        for given in ["ab\ncd\nef", "ab\r\ncd\r\nef", "ab\r\ncd\nef\n"] {
            let all = secrets(&[given]);
            for text in ["ab\ncd\nef", "ab\r\ncd\r\nef"] {
                assert_eq!(all.count(text, false), 1, "{given:?} {text:?}");
                assert_eq!(all.count(&json!([text]).to_string(), true), 1);
                let packed = json!(text).to_string();
                assert!(all.raw_forms().in_bytes(packed.as_bytes()));
            }
        }
    }

    #[test]
    fn a_text_is_replaced_where_it_was() {
        assert_eq!(first(&["pass"], "a pass, Pass", false), "a ［消去］, Pass");
        // 文章の中の、エスケープされたもの
        assert_eq!(
            first(&["a\"b"], r#"log: "a\"b""#, false),
            "log: \"［消去］\""
        );
        // 長い方で消す。重なりも一つにする
        assert_eq!(first(&["pass", "password"], "password", false), SIGN);
        assert_eq!(first(&["abcd", "cdef"], "xabcdefx", false), "x［消去］x");
        assert!(secrets(&["pass"]).erased("PASS", false).is_empty());
    }

    /// 置く文字が、消す文字列を含むか、置いた後の並びが、また消す文字列になる
    #[test]
    fn a_sign_never_brings_the_string_back() {
        assert_eq!(first(&["消去"], "x消去y", false), "x■y");
        let all = secrets(&["abcd"]).erased("ababcdcd", false);
        assert_eq!(all, ["ab［消去］cd", "ab■cd", ""]);
        assert_eq!(
            first(&["］後ろ", "秘密"], "秘密後ろ", false),
            "［消去［消去］"
        );
    }

    #[test]
    fn a_string_cut_in_two_is_found_across() {
        let all = secrets(&["hunter22"]);
        let found = all.across(&["my hun", "te", "r22 end", "hunter22"]);
        let found: Vec<_> = found.iter().map(|part| part.first().cloned()).collect();
        assert_eq!(found, [Some(3..6), Some(0..2), Some(0..3), None]);
        let (head, tail) = all.edges("... hunt", "er22 ... hunter22").unwrap();
        assert_eq!((head.as_str(), tail.as_str()), ("... ", " ... "));
        assert!(all.edges("... x", "y ...").is_none());
    }

    proptest! {
        /// どの文章でも、消した後には、どの書き方でも残らず、JSONはJSONのまま
        #[test]
        fn nothing_is_left_and_json_is_whole(
            secret in "[a-c\"\\\\n/あ]{2,5}",
            parts in prop::collection::vec("[a-c\"\\\\n/あ \n]{0,6}", 1..5),
            glue in 0..3_usize,
        ) {
            prop_assume!(secret.trim().chars().count() > 1);
            let all = secrets(&[&secret]);
            let text = parts.join(&secret);
            let nested = |text: &str| json!({ "a": text, text: [text] }).to_string();
            let (text, json) = match glue {
                0 => (text, false),
                1 => (nested(&text), true),
                _ => (nested(&nested(&text)), true),
            };
            for new in all.erased(&text, json) {
                prop_assert_eq!(all.count(&new, json), 0);
                prop_assert!(!json || serde_json::from_str::<Value>(&new).is_ok(), "{}", new);
            }
            prop_assert!(!all.erased(&text, json).is_empty() || all.count(&text, json) == 0);
        }
    }
}
