use super::*;
use acz_core_domain::{SetFields, TemplateFields, TemplateMember, TemplateSet, ThreadTemplate};
use std::collections::BTreeMap;

pub type Peers = BTreeMap<String, String>;

/// 無いテンプレートの指定は、DB の参照の制約で見つける。
fn constraint(err: rusqlite::Error) -> StoreError {
    match err.sqlite_error_code() {
        Some(rusqlite::ErrorCode::ConstraintViolation) => StoreError::InvalidTemplate,
        _ => err.into(),
    }
}

fn template_row(r: &Row) -> rusqlite::Result<ThreadTemplate> {
    Ok(ThreadTemplate {
        template_id: r.get(0)?,
        fields: TemplateFields {
            name: r.get(1)?,
            description: r.get(2)?,
            role: ThreadRole::parse(&r.get::<_, String>(3)?)
                .ok_or(rusqlite::Error::InvalidQuery)?,
            profile: r.get(4)?,
            default_title: r.get(5)?,
            instruction: r.get(6)?,
        },
        created_at: r.get(7)?,
    })
}

fn set_row(r: &Row) -> rusqlite::Result<TemplateSet> {
    Ok(TemplateSet {
        set_id: r.get(0)?,
        fields: SetFields {
            name: r.get(1)?,
            description: r.get(2)?,
            members: serde_json::from_str(&r.get::<_, String>(3)?).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
        },
        created_at: r.get(4)?,
    })
}
impl Store {
    pub fn templates(&self) -> StoreResult<Vec<ThreadTemplate>> {
        Ok(self
            .conn
            .prepare("SELECT * FROM thread_templates ORDER BY created_at, rowid")?
            .query_map([], template_row)?
            .collect::<Result<_, _>>()?)
    }

    pub fn sets(&self) -> StoreResult<Vec<TemplateSet>> {
        Ok(self
            .conn
            .prepare("SELECT * FROM template_sets ORDER BY created_at, rowid")?
            .query_map([], set_row)?
            .collect::<Result<_, _>>()?)
    }

    pub fn linked_template(&self, id: &str) -> StoreResult<Option<(ThreadTemplate, Peers)>> {
        let row = self
            .conn
            .query_row(
                "SELECT t.*, l.peers_json FROM thread_template_links l
             JOIN thread_templates t USING(template_id) WHERE l.thread_id=?",
                [id],
                |r| Ok((template_row(r)?, r.get::<_, String>(8)?)),
            )
            .optional()?;
        row.map(|(template, json)| {
            let peers =
                serde_json::from_str(&json).map_err(|e| StoreError::Corrupt(e.to_string()))?;
            Ok((template, peers))
        })
        .transpose()
    }

    pub fn attach_template(&mut self, id: &str, template: Option<&str>) -> StoreResult<Thread> {
        let tx = self.write_tx()?;
        let thread = Self::read_thread(&tx, id)?;
        if thread.status == ThreadStatus::Archived {
            return Err(StoreError::ThreadArchived);
        }
        tx.execute(
            "INSERT INTO thread_template_links(thread_id,template_id,attached_at) VALUES(?,?,?)
             ON CONFLICT(thread_id) DO UPDATE SET template_id=excluded.template_id,attached_at=excluded.attached_at",
                params![id,template,now_ms()],
        ).map_err(constraint)?;
        tx.commit()?;
        Ok(thread)
    }
    /// 全員の選択を確定してから、同じ版の役割と相方をまとめて保存する。
    pub fn launch_templates(
        &mut self,
        project: NewProject,
        template: Option<String>,
        set: Option<String>,
        resolve: impl Fn(&TemplateFields) -> StoreResult<Value>,
    ) -> StoreResult<Vec<Thread>> {
        let tx = self.write_tx()?;
        let members = match (template, set) {
            (Some(template_id), None) => vec![TemplateMember {
                template_id,
                slot: String::new(),
                title: None,
            }],
            (None, Some(id)) => {
                tx.query_row("SELECT * FROM template_sets WHERE set_id=?", [id], set_row)
                    .optional()?
                    .ok_or(StoreError::InvalidTemplate)?
                    .fields
                    .members
            }
            _ => return Err(StoreError::InvalidTemplate),
        };
        let mut ids = Peers::new();
        let mut plan = Vec::new();
        for m in members {
            let t = tx
                .query_row(
                    "SELECT * FROM thread_templates WHERE template_id=?",
                    [&m.template_id],
                    template_row,
                )
                .optional()?
                .ok_or(StoreError::InvalidTemplate)?;
            let selection = resolve(&t.fields)?;
            ids.insert(m.slot.clone(), new_id());
            plan.push((m, t.fields, selection));
        }
        let cwd = project.root_path.clone();
        let project = Self::ensure_project_tx(&tx, project)?;
        let mut result = Vec::new();
        for (m, t, selection) in plan {
            let mut peers = ids.clone();
            let id = peers.remove(&m.slot).unwrap();
            result.push(Self::insert_thread(
                &tx,
                &id,
                NewThread {
                    project_id: project.project_id.clone(),
                    parent_thread_id: None,
                    role: t.role,
                    title: m.title.unwrap_or(t.default_title),
                    cwd: cwd.clone(),
                },
            )?);
            let now = now_ms();
            insert_event(
                &tx,
                &id,
                None,
                event_kind::PROVIDER_SELECTED,
                &selection,
                now,
            )?;
            tx.execute(
                "INSERT INTO thread_template_links VALUES(?,?,?,?)",
                params![id, m.template_id, json!(peers).to_string(), now],
            )?;
        }
        tx.commit()?;
        Ok(result)
    }
}
