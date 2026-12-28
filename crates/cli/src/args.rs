//! 引数の読み方。`acz` の操作に共通。

use crate::terminal::Refused;

/// 値を取る指定。どの操作のものも、ここに並べる。操作の名前より前に置かれても、値と語を取り違えないため
const VALUED: [&str; 32] = [
    "--about",
    "--actor",
    "--actor-name",
    "--after",
    "--as",
    "--body",
    "--choice",
    "--continue",
    "--continues",
    "--accept-unread",
    "--count",
    "--data",
    "--expect",
    "--for",
    "--input",
    "--kind",
    "--limit",
    "--match",
    "--only",
    "--place",
    "--op",
    "--profile",
    "--provider",
    "--reason",
    "--replace",
    "--space",
    "--task",
    "--title",
    "--to",
    "--type",
    "--wait",
    "--workspace",
];
/// 何度でも書ける指定
const REPEATED: [&str; 1] = ["--choice"];

/// 引数を、語と指定に分けたもの。指定は、語の前にも後にも置ける
pub(crate) struct Args<'a> {
    pub(crate) words: Vec<&'a str>,
    options: Vec<(&'a str, Option<&'a str>)>,
}

impl<'a> Args<'a> {
    pub(crate) fn split(args: &'a [String]) -> Self {
        let (mut words, mut options) = (vec![], vec![]);
        let mut args = args.iter().map(String::as_str).peekable();
        while let Some(arg) = args.next() {
            if arg == "--body" {
                // 本文は、`--` で始まってもよい
                options.push((arg, args.next()));
            } else if VALUED.contains(&arg) {
                options.push((arg, args.next_if(|value| !value.starts_with("--"))));
            } else if arg.starts_with('-') {
                options.push((arg, None));
            } else {
                words.push(arg);
            }
        }
        Self { words, options }
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.options.iter().any(|(option, _)| *option == name)
    }

    pub(crate) fn value(&self, name: &str) -> Option<&'a str> {
        let mut options = self.options.iter();
        options.find(|(option, _)| *option == name)?.1
    }

    /// 書いた順の、全部の値
    pub(crate) fn values(&self, name: &str) -> Vec<&'a str> {
        let options = self.options.iter();
        let named = options.filter(|(option, _)| *option == name);
        named.filter_map(|(_, value)| *value).collect()
    }

    /// 使える指定だけが、一度ずつ（[`REPEATED`] を除く）、値も付いてあること。渡された値は、断りの文に出さない
    pub(crate) fn check(&self, known: &[&str], usage: &str) -> Result<(), Refused> {
        for (at, (name, value)) in self.options.iter().enumerate() {
            let say = if !known.contains(name) {
                "知らない指定がある"
            } else if value.is_none() && VALUED.contains(name) {
                "値のない指定がある"
            } else if !REPEATED.contains(name)
                && self.options[..at].iter().any(|(before, _)| before == name)
            {
                "同じ指定が二度ある"
            } else {
                continue;
            };
            return Err(Refused("invalid_input", format!("{say}\n{usage}")));
        }
        Ok(())
    }
}
