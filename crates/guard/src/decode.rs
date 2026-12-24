//! ファイルの中身を、文字として読む。

/// 読めた文章。
pub(crate) enum Text {
    /// 全部を読めた。
    Whole(String),
    /// 文字の種類が分からず、英数字だけを読めた。
    Ascii(String),
    Binary,
}

/// UTF-8、UTF-16、分からない文字、二進を見分ける。`.gitattributes` の指定には従わない。
pub(crate) fn text(bytes: &[u8]) -> Text {
    let wide = |little: bool, bytes: &[u8]| {
        let (pairs, rest) = bytes.as_chunks::<2>();
        let units = pairs.iter().map(|pair| match little {
            true => u16::from_le_bytes(*pair),
            false => u16::from_be_bytes(*pair),
        });
        let read: Result<String, _> = char::decode_utf16(units).collect();
        read.ok().filter(|_| rest.is_empty())
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => return wide(true, rest).map_or(Text::Binary, Text::Whole),
        [0xFE, 0xFF, rest @ ..] => return wide(false, rest).map_or(Text::Binary, Text::Whole),
        _ => {}
    }
    if !bytes.contains(&0) {
        let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        return match std::str::from_utf8(bytes) {
            Ok(text) => Text::Whole(text.to_string()),
            Err(_) => Text::Ascii(String::from_utf8_lossy(bytes).into_owned()),
        };
    }
    // 印のないUTF-16。英数字の片側に、0が並ぶ。
    let zeros = |from: usize| {
        bytes
            .iter()
            .skip(from)
            .step_by(2)
            .filter(|b| **b == 0)
            .count()
    };
    let half = bytes.len() / 2;
    for (little, there, other) in [(true, zeros(1), zeros(0)), (false, zeros(0), zeros(1))] {
        if half > 0 && there * 10 >= half * 4 && other == 0 {
            let read = wide(little, bytes);
            let plain = |c: char| !c.is_control() || matches!(c, '\n' | '\r' | '\t');
            if let Some(read) = read.filter(|text| text.chars().all(plain)) {
                return Text::Whole(read);
            }
        }
    }
    Text::Binary
}

/// Git LFSの、実体の代わりに置く文。実体の大きさを返す。
pub(crate) fn lfs_pointer(bytes: &[u8]) -> Option<Option<u64>> {
    if bytes.len() > 1024 || !bytes.starts_with(b"version https://git-lfs.github.com/spec/") {
        return None;
    }
    let text = String::from_utf8_lossy(bytes);
    let size = text.lines().find_map(|line| line.strip_prefix("size "));
    Some(size.and_then(|size| size.trim().parse().ok()))
}

/// `\uXXXX` と `%XX` を戻した文。どちらもなければ `None`。日本語の名前は、JSONやURLでこう書かれる。
pub(crate) fn unescaped(line: &str) -> Option<String> {
    if !line.contains("\\u") && !line.contains('%') {
        return None;
    }
    let bytes = line.as_bytes();
    let hex = |from: usize, length: usize| {
        let digits = bytes.get(from..from + length)?;
        let all = digits.iter().all(u8::is_ascii_hexdigit);
        let digits = std::str::from_utf8(digits).ok().filter(|_| all)?;
        u32::from_str_radix(digits, 16).ok()
    };
    let (mut out, mut at) = (Vec::with_capacity(bytes.len()), 0);
    let mut changed = false;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && let Some(byte) = hex(at + 1, 2)
        {
            out.push(byte as u8);
            at += 3;
            changed = true;
        } else if bytes[at..].starts_with(b"\\u")
            && let Some(first) = hex(at + 2, 4)
        {
            at += 6;
            changed = true;
            let mut units = vec![first as u16];
            if (0xD800..0xDC00).contains(&first)
                && bytes[at..].starts_with(b"\\u")
                && let Some(second) = hex(at + 2, 4)
            {
                units.push(second as u16);
                at += 6;
            }
            out.extend(String::from_utf16_lossy(&units).as_bytes());
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    changed.then(|| String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(bytes: &[u8]) -> Option<String> {
        match text(bytes) {
            Text::Whole(text) => Some(text),
            _ => None,
        }
    }

    #[test]
    fn wide_text_is_read_and_binary_is_not() {
        let little: Vec<u8> = "架空 name\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let big: Vec<u8> = "plain name\n"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        let marked = [&[0xFF, 0xFE][..], &little].concat();
        assert_eq!(whole(&marked).as_deref(), Some("架空 name\n"));
        assert_eq!(whole(&big).as_deref(), Some("plain name\n"));
        assert_eq!(whole("\u{feff}a".as_bytes()).as_deref(), Some("a"));
        assert!(matches!(text(&[0x93, 0xFA, b'a']), Text::Ascii(t) if t.ends_with('a')));
        for binary in [
            &b"\x7fELF\x01\0\0\0\0\0\0\0"[..],
            b"PNG\0\0\0\rIHDR",
            &[0xFF, 0xFE, 0],
        ] {
            assert!(matches!(text(binary), Text::Binary));
        }
    }

    #[test]
    fn escapes_are_undone() {
        assert_eq!(unescaped(r"a\u67b6\u7a7ab").as_deref(), Some("a架空b"));
        assert_eq!(
            unescaped("?q=%E6%9E%B6%E7%A9%BA").as_deref(),
            Some("?q=架空")
        );
        assert_eq!(unescaped(r"\ud83d\ude00").as_deref(), Some("😀"));
        for same in ["100%", r"\u12", "plain", "%zz"] {
            assert_eq!(unescaped(same), None, "{same}");
        }
    }
}
