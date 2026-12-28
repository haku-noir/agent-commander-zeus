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
