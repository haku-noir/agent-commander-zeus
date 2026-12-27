//! 3製品から、同じ文字列を消す画面の口（docs/DETAIL.md 11章「秘密を消す」）。
//!
//! 本文に消す文字列が入るので、読めない本文のわけを返さない。ふつうの変更の口（操作の照合値を残す）は使わない。

use acz_cli::redact::Word;
use acz_store::{Guard, OtherAttachment};
use axum::Router;
use axum::routing::post;
use serde::{Deserialize, Serialize};

use crate::desk::erasures::{Looked, Told};
use crate::desk::http::{Hub, Json, Quiet, Refused, Screen, blocking};
use crate::desk::outside::Reach;

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/erasures/look", post(look))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    word: Word,
}

#[derive(Serialize)]
struct Side {
    product: &'static str,
    /// `read`、`unavailable`、`unlinked`
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    why: Option<String>,
    /// `read` のときだけ
    #[serde(flatten)]
    told: Option<Told>,
}

#[derive(Serialize)]
struct Shown {
    /// 消す順。ACZの会話が最後
    products: Vec<Side>,
    whole: bool,
    needs_count: bool,
    needs: Vec<&'static str>,
    guards: Vec<Guard>,
    attachments: Vec<OtherAttachment>,
}

fn side(product: &'static str, one: Reach<Told>) -> Side {
    let (state, why, told) = match one {
        Reach::Read(told) => ("read", None, Some(told)),
        Reach::Unavailable(why) => ("unavailable", Some(why), None),
        Reach::Unlinked => ("unlinked", None, None),
    };
    Side {
        product,
        state,
        why,
        told,
    }
}

fn shown(all: Looked) -> Shown {
    Shown {
        whole: all.is_whole(),
        needs_count: all.short,
        needs: match all.unreachable {
            true => vec!["accept_unreachable"],
            false => vec![],
        },
        guards: all.guards,
        attachments: all.attachments,
        products: all
            .sides
            .into_iter()
            .map(|(name, one)| side(name, one))
            .collect(),
    }
}

async fn look(screen: Screen, Quiet(ask): Quiet<Ask>) -> Result<Json<Shown>, Refused> {
    let work = move || Ok(Json(shown(screen.desk.look_everywhere(&ask.word)?)));
    blocking(work).await?
}
