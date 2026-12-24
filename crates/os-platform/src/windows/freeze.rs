//! 書き込みの拒否を、アクセス権の一覧（DACL）の先頭に置く。
//!
//! 置くのは、並んだ二つか三つの項目。
//!
//! 1. 誰でも（`Everyone`）への、書くこと、足すこと、消すこと、属性を変えることの拒否。
//! 2. 誰も持たない、ACZだけの番号への、同じ拒否。働きはなく、ACZが付けたことの印になる。利用者が前から
//!    付けていた同じ拒否と、見分けるため。
//! 3. 根だけ、付け終えたことの印。
//!
//! 一覧のほかの項目は、順番も中身も変えない。引き継ぐ設定も変えない。

use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, SetKernelObjectSecurity,
};

use crate::freeze::Mark;

const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
/// フォルダも、リンクそのものも開ける。
const OPEN_ITSELF: u32 = 0x0200_0000 | 0x0020_0000;
const SHARE_ALL: u32 = 7;

/// 中身を書く、足す、拡張の属性を書く、中のものを消す、属性を書く、消す。読むことと、権限を変えることは含まない。
const WRITES: u32 = 0x2 | 0x4 | 0x10 | 0x40 | 0x100 | 0x0001_0000;

// S-1-1-0
const EVERYONE: &[u8] = &[1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
// S-1-9-4277082-1 と -2。9は、それぞれのアプリが決めて使う番号。4277082 は「ACZ」の文字
const BANNED: &[u8] = &[1, 2, 0, 0, 0, 0, 0, 9, 0x5A, 0x43, 0x41, 0, 1, 0, 0, 0];
const FINISHED: &[u8] = &[1, 2, 0, 0, 0, 0, 0, 9, 0x5A, 0x43, 0x41, 0, 2, 0, 0, 0];

const HEAD: usize = 8;

fn unreadable() -> Error {
    Error::new(ErrorKind::InvalidData, "アクセス権の一覧を読めない")
}

fn two(from: &[u8], at: usize) -> Result<usize> {
    let bytes = from.get(at..at + 2).ok_or_else(unreadable)?;
    Ok(usize::from(u16::from_le_bytes([bytes[0], bytes[1]])))
}

fn four(from: &[u8], at: usize) -> Result<usize> {
    let bytes = from.get(at..at + 4).ok_or_else(unreadable)?;
    let bytes = bytes.try_into().map_err(|_| unreadable())?;
    Ok(u32::from_le_bytes(bytes) as usize)
}

/// 拒否の項目。引き継がせない。
fn entry(who: &[u8]) -> Vec<u8> {
    let size = (HEAD + who.len()) as u16;
    [&[1, 0], &size.to_le_bytes()[..], &WRITES.to_le_bytes(), who].concat()
}

/// 項目の一つずつ。
fn entries(acl: &[u8]) -> Result<Vec<&[u8]>> {
    let (count, mut at) = (two(acl, 4)?, HEAD);
    let mut all = Vec::with_capacity(count);
    for _ in 0..count {
        let size = two(acl, at + 2)?;
        let one = acl.get(at..at + size).filter(|one| one.len() >= 4);
        all.push(one.ok_or_else(unreadable)?);
        at += size;
    }
    Ok(all)
}

/// ACZの付けた項目が、働く所に、そろっているか。並べ替えられていれば、付いていないとみなす。
fn mark_of(entries: &[&[u8]]) -> Mark {
    match entries {
        [one, two, rest @ ..] if *one == entry(EVERYONE) && *two == entry(BANNED) => {
            match rest.first().is_some_and(|three| *three == entry(FINISHED)) {
                true => Mark::Finished,
                false => Mark::Banned,
            }
        }
        _ => Mark::None,
    }
}

/// ACZの付けた項目を除いた一覧。印のない同じ拒否は、利用者のものなので残す。
fn without<'a>(entries: &[&'a [u8]]) -> Vec<&'a [u8]> {
    let ours = [entry(BANNED), entry(FINISHED)];
    let mut kept: Vec<&[u8]> = vec![];
    for one in entries {
        if *one == ours[0] {
            // 印の前にある拒否。並べ替えられていても、同じものを一つだけ外す。
            let ban = entry(EVERYONE);
            if let Some(at) = kept.iter().rposition(|one| *one == ban) {
                kept.remove(at);
            }
        } else if *one != ours[1] {
            kept.push(one);
        }
    }
    kept
}

fn list(acl: &[u8], entries: &[&[u8]]) -> Result<Vec<u8>> {
    let body = entries.concat();
    let size = u16::try_from(HEAD + body.len());
    let size = size.map_err(|_| Error::other("アクセス権の一覧が長すぎて、足せない"))?;
    let count = entries.len() as u16;
    let head = [
        &acl[..2],
        &size.to_le_bytes(),
        &count.to_le_bytes(),
        &[0, 0],
    ];
    Ok([&head.concat()[..], &body].concat())
}

fn open(path: &Path, access: u32) -> Result<File> {
    std::fs::OpenOptions::new()
        .access_mode(access)
        .share_mode(SHARE_ALL)
        .custom_flags(OPEN_ITSELF)
        .open(path)
}

/// 一覧と、その働き方の印。
fn read(file: &File) -> Result<(Vec<u8>, usize)> {
    let mut space = vec![0u32; 256];
    loop {
        let (size, mut needed) = (space.len() * 4, 0);
        // SAFETY: 書き込み先は、この関数の中の配列で、大きさも合わせて渡している。ハンドルは `file` が持つ。
        let done = unsafe {
            GetKernelObjectSecurity(
                file.as_raw_handle(),
                DACL_SECURITY_INFORMATION,
                space.as_mut_ptr().cast(),
                size as u32,
                &mut needed,
            )
        };
        if done != 0 {
            break;
        }
        let error = Error::last_os_error();
        if needed as usize <= size {
            return Err(error);
        }
        space = vec![0; (needed as usize).div_ceil(4)];
    }
    let all: Vec<u8> = space.iter().flat_map(|part| part.to_ne_bytes()).collect();
    // 版、予備、印、持ち主・組・監査・一覧の位置。
    const PRESENT: usize = 0x4;
    let (control, at) = (two(&all, 2)?, four(&all, 16)?);
    if control & PRESENT == 0 || at == 0 {
        // 一覧がないのは、誰でも何でもできる設定。拒否を足すと、外した後に元へ戻せない。
        return Err(Error::other("アクセス権の一覧がない"));
    }
    let acl = all
        .get(at..at + two(&all, at + 2)?)
        .ok_or_else(unreadable)?;
    Ok((acl.to_vec(), control))
}

pub(crate) fn ban_mark(path: &Path) -> Result<Mark> {
    let (acl, _) = read(&open(path, READ_CONTROL)?)?;
    Ok(mark_of(&entries(&acl)?))
}

/// 並べ替えられたものも含めて、ACZの付けた項目が一つでもあるか。
pub(crate) fn has_ban(path: &Path) -> Result<bool> {
    let (acl, _) = read(&open(path, READ_CONTROL)?)?;
    let all = entries(&acl)?;
    Ok(without(&all).len() < all.len())
}

pub(crate) fn set_ban_mark(path: &Path, wanted: Mark) -> Result<()> {
    if wanted == Mark::None && !has_ban(path)? {
        return Ok(());
    }
    let file = open(path, READ_CONTROL | WRITE_DAC)?;
    let (acl, control) = read(&file)?;
    let now = entries(&acl)?;
    let mut new = without(&now);
    if mark_of(&now) == wanted && wanted != Mark::None {
        return Ok(());
    }
    let ours = [entry(EVERYONE), entry(BANNED), entry(FINISHED)];
    let ours = match wanted {
        Mark::None => &ours[..0],
        Mark::Banned => &ours[..2],
        Mark::Finished => &ours[..],
    };
    new.splice(0..0, ours.iter().map(Vec::as_slice));
    write(&file, &list(&acl, &new)?, control)?;
    // 権限のないファイルシステムでは、書けたように見えて残らない。
    match mark_of(&entries(&read(&file)?.0)?) == wanted {
        true => Ok(()),
        false => Err(Error::other("アクセス権を残せない")),
    }
}

fn write(file: &File, acl: &[u8], control: usize) -> Result<()> {
    const PRESENT: usize = 0x4;
    /// 引き継ぎの計算を済ませてあること。もう一つの印で頼まないと、消される。
    const INHERITED: usize = 0x400;
    const KEEP_INHERITED: usize = 0x100;
    /// 上のフォルダから引き継がないこと。
    const PROTECTED: usize = 0x1000;
    const ONE_BLOCK: usize = 0x8000;
    let mut new = ONE_BLOCK | PRESENT | (control & (INHERITED | PROTECTED));
    if control & INHERITED != 0 {
        new |= KEEP_INHERITED;
    }
    let mut all = vec![1, 0];
    all.extend((new as u16).to_le_bytes());
    all.extend([0; 12]);
    all.extend(20u32.to_le_bytes());
    all.extend(acl);
    all.resize(all.len().next_multiple_of(4), 0);
    let all: Vec<u32> = all
        .as_chunks()
        .0
        .iter()
        .map(|part| u32::from_ne_bytes(*part))
        .collect();
    // SAFETY: 渡すのは、この関数の中で組み立てた、位置と大きさの合った一続きの値。ハンドルは `file` が持つ。
    let done = unsafe {
        SetKernelObjectSecurity(
            file.as_raw_handle(),
            DACL_SECURITY_INFORMATION,
            all.as_ptr().cast_mut().cast(),
        )
    };
    match done {
        0 => Err(Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const READS: &[u8] = &[
        0, 3, 20, 0, 0xA9, 0, 0x12, 0, 1, 1, 0, 0, 0, 0, 0, 5, 11, 0, 0, 0,
    ];

    fn acl(all: &[&[u8]]) -> Vec<u8> {
        list(&[2, 0], all).unwrap()
    }

    /// 利用者の項目は、順番も、同じ拒否も、そのまま残る
    #[test]
    fn only_our_entries_come_and_go() {
        let (ban, banned, finished) = (entry(EVERYONE), entry(BANNED), entry(FINISHED));
        let theirs = [&ban[..], READS, &ban, READS];
        for (now, mark) in [
            (vec![&ban[..], &banned], Mark::Banned),
            (vec![&ban, &banned, &finished], Mark::Finished),
        ] {
            let all = [&now[..], &theirs].concat();
            let bytes = acl(&all);
            assert_eq!(mark_of(&entries(&bytes).unwrap()), mark);
            assert_eq!(without(&entries(&bytes).unwrap()), theirs);
        }
        // 利用者が付けた拒否だけでは、付いたことにならない
        assert_eq!(mark_of(&theirs), Mark::None);
        assert_eq!(without(&theirs), theirs);
        // 並べ替えられたら、働かないことがあるので、付いていないとみなす。外すときは、残さない
        let moved = [READS, &ban, &banned];
        assert_eq!(mark_of(&moved), Mark::None);
        assert_eq!(without(&moved), [READS]);
    }

    #[test]
    fn broken_or_full_lists_are_refused() {
        let whole = acl(&[READS]);
        for cut in [0, 3, 9, whole.len() - 1] {
            assert!(entries(&whole[..cut]).is_err(), "{cut}");
        }
        let mut none = whole.clone();
        none[HEAD + 2] = 0;
        assert!(entries(&none).is_err());
        assert!(list(&[2, 0], &vec![READS; 4000]).is_err());
    }
}
