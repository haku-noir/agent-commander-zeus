//! サーバーが止まっているときに、端末が鍵を取って直に消す所。鍵は、3製品で消し終えるまで持つ。

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use acz_store::{
    DataRoot, Everywhere, Look, Reader, RedactError, Secrets, SideState, StoreError, TurnError,
    Ulid, Wish, Writer, pending_erasures,
};
use serde_json::Value;

use super::{ACZ, Home};
use crate::peers::{Peers, Product};
use crate::redact::{Eraser, Memory, Reply, erase_own, stored};
use crate::terminal::Refused;

pub(crate) struct Alone {
    writer: Mutex<Writer>,
    root: DataRoot,
    linked: Vec<Product>,
    peers: Option<Peers>,
}

fn failed(error: &StoreError) -> Refused {
    let say = match error {
        StoreError::OpMismatch => error.to_string(),
        error => stored(error).into(),
    };
    Refused(error.code(), say)
}

fn turned(error: TurnError) -> Refused {
    match error {
        TurnError::Store(error) => failed(&error),
        _ => Alone::broken(),
    }
}

impl Alone {
    pub(crate) fn new(writer: Writer, root: &DataRoot, config: &Path) -> Result<Self, Refused> {
        let linked = Reader::open(root).map_err(|error| failed(&error))?;
        let linked = linked.linked_products().map_err(turned)?;
        let linked: Vec<Product> = linked
            .iter()
            .filter_map(|name| Product::named(name))
            .collect();
        Ok(Self {
            writer: writer.into(),
            root: root.clone(),
            peers: Peers::alone(config, root, &linked),
            linked,
        })
    }

    fn writer(&self) -> MutexGuard<'_, Writer> {
        self.writer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read<T>(&self, read: impl FnOnce(&Reader) -> Result<T, TurnError>) -> Result<T, Refused> {
        let reader = Reader::open(&self.root).map_err(|error| failed(&error))?;
        read(&reader).map_err(turned)
    }
}

impl Home for Alone {
    type Stop = Refused;

    fn broken() -> Refused {
        let say = "消し終えられなかった。同じ操作IDで、もう一度行うと、続きを行う";
        Refused("internal", say.into())
    }

    fn wrong(say: String) -> Refused {
        Refused("invalid_input", say)
    }

    fn peers(&self) -> Option<&Peers> {
        self.peers.as_ref()
    }

    fn is_linked(&self, product: &str) -> bool {
        self.linked.iter().any(|one| one.name() == product)
    }

    fn user(&self, product: &str) -> Result<Option<String>, Refused> {
        // ACZの記録に残すのは、WMHの担当だけ
        let product = if product == ACZ { "wmh" } else { product };
        self.read(|reader| reader.acting_user(product))
    }

    fn look(&self, secrets: &Secrets) -> Result<Result<(Look, Memory), RedactError>, Refused> {
        Ok(self.writer().look(secrets))
    }

    fn erase(&self, wish: Wish) -> Result<Reply, Refused> {
        Ok(erase_own(wish, &mut *self.writer()))
    }

    fn has_redacted(&self, op: Ulid) -> Result<bool, Refused> {
        self.read(|reader| reader.has_redacted(op))
    }

    fn stopped(&self) -> Result<Vec<Ulid>, Refused> {
        let all = pending_erasures(&self.root).map_err(|error| failed(&error))?;
        let all = all.into_iter().filter(|one| one.waits_for.is_empty());
        Ok(all.filter_map(|one| one.op?.parse().ok()).collect())
    }

    fn before(&self, op: Ulid) -> Result<Option<Everywhere>, Refused> {
        self.read(|reader| reader.everywhere_of(op))
    }

    fn begin(
        &self,
        op: Ulid,
        reason: &str,
        sides: &[(&'static str, Option<u64>)],
    ) -> Result<(), Refused> {
        let begun = self.writer().begin_everywhere(op, reason, sides);
        begun.map(|_| ()).map_err(|error| failed(&error))
    }

    fn note(
        &self,
        op: Ulid,
        product: &str,
        state: SideState,
        result: Option<&Value>,
    ) -> Result<(), Refused> {
        let noted = self.writer().note_side(op, product, state, result);
        noted.map_err(|error| failed(&error))
    }

    /// 鍵を持っているので、ほかの消去は進んでいない。
    fn alone<T>(&self, _: Ulid, work: impl FnOnce() -> T) -> Result<T, Refused> {
        Ok(work())
    }

    fn now(&self, _: Ulid, _: &'static str) {}
}

#[cfg(test)]
mod tests {
    use acz_store::SystemSource;
    use serde_json::json;

    use super::*;
    use crate::everywhere::{Job, Shown, look_everywhere};
    use crate::redact::Word;

    const OP: &str = "01QAP8QZ00M6V3H9Q2E7J5S0YD";

    /// 見た後、消す前に、`meanwhile` を行う所。ほかの係が、写しを消すか、増やすのに当たる
    struct Busy<'a> {
        home: Alone,
        meanwhile: Mutex<Vec<&'a str>>,
    }

    impl Busy<'_> {
        fn db(&self) -> rusqlite::Connection {
            let db = self.home.root.sky().join("acz.sqlite3");
            rusqlite::Connection::open(db).unwrap()
        }
    }

    impl Home for Busy<'_> {
        type Stop = Refused;

        fn broken() -> Refused {
            Alone::broken()
        }
        fn wrong(say: String) -> Refused {
            Alone::wrong(say)
        }
        fn peers(&self) -> Option<&Peers> {
            None
        }
        fn is_linked(&self, _: &str) -> bool {
            false
        }
        fn user(&self, _: &str) -> Result<Option<String>, Refused> {
            Ok(None)
        }
        fn look(&self, secrets: &Secrets) -> Result<Result<(Look, Memory), RedactError>, Refused> {
            self.home.look(secrets)
        }
        fn erase(&self, wish: Wish) -> Result<Reply, Refused> {
            if let Some(sql) = self.meanwhile.lock().unwrap().pop() {
                self.db().execute_batch(sql).unwrap();
            }
            self.home.erase(wish)
        }
        fn has_redacted(&self, op: Ulid) -> Result<bool, Refused> {
            self.home.has_redacted(op)
        }
        fn stopped(&self) -> Result<Vec<Ulid>, Refused> {
            self.home.stopped()
        }
        fn before(&self, op: Ulid) -> Result<Option<Everywhere>, Refused> {
            self.home.before(op)
        }
        fn begin(
            &self,
            op: Ulid,
            reason: &str,
            sides: &[(&'static str, Option<u64>)],
        ) -> Result<(), Refused> {
            self.home.begin(op, reason, sides)
        }
        fn note(
            &self,
            op: Ulid,
            product: &str,
            state: SideState,
            result: Option<&Value>,
        ) -> Result<(), Refused> {
            self.home.note(op, product, state, result)
        }
        fn alone<T>(&self, op: Ulid, work: impl FnOnce() -> T) -> Result<T, Refused> {
            self.home.alone(op, work)
        }
        fn now(&self, _: Ulid, _: &'static str) {}
    }

    /// 見てから消すまでに写しが減っただけなら、数え直して消す。増えたか、短い文字列なら、消さない。いつまでも重なれば、やめる
    #[test]
    fn copies_erased_meanwhile_are_counted_again() {
        const LESS: &str =
            "DELETE FROM settings WHERE key = (SELECT min(key) FROM settings WHERE key LIKE 'x%')";
        const MORE: &str =
            "INSERT INTO settings VALUES ('z', '\"架空の合言葉あおぞら です\"', 'x')";
        let long = "架空の合言葉あおぞら";
        for (word, meanwhile, state) in [
            (long, vec![LESS], "done"),
            (long, vec![LESS, LESS], "done"),
            (long, vec![LESS; 3], "changed"),
            (long, vec![MORE], "changed"),
            ("です", vec![LESS], "changed"),
        ] {
            let folder = tempfile::tempdir().unwrap();
            let root = DataRoot::new(folder.path().join("cosmos")).unwrap();
            let writer = Writer::create(&root, SystemSource).unwrap();
            let home = Alone::new(writer, &root, folder.path()).ok().unwrap();
            let home = Busy {
                home,
                meanwhile: meanwhile.clone().into(),
            };
            let said = json!(format!("{long} です"));
            for n in 0..5 {
                let sql = "INSERT INTO settings VALUES ('x' || ?1, ?2, 'x')";
                home.db().execute(sql, (n, said.to_string())).unwrap();
            }
            let op = OP.parse().unwrap();
            let word: Word = serde_json::from_value(json!(word)).unwrap();
            let looked = look_everywhere(&home, &word).unwrap_or_else(|why| panic!("{}", why.1));
            let seen = Shown::from(&looked);
            assert_eq!(seen.counts(&[ACZ]), [(ACZ, Some(5))]);
            home.begin(op, "架空", &seen.counts(&[ACZ])).ok().unwrap();
            let before = home.before(op).ok().flatten().unwrap();
            let job = Job {
                op,
                word,
                seen,
                reason: "架空".into(),
                accept_unreachable: false,
                attachments: vec![],
                before,
                resumed: false,
            };
            assert!(job.run(&home, &[ACZ]));
            let done = home.before(op).ok().flatten().unwrap();
            let tried = meanwhile.len();
            assert_eq!(
                done.products[0].state, state,
                "{tried} {:?}",
                done.products[0]
            );
        }
    }
}
