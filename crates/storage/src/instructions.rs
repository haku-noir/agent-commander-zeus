use super::{Store, StoreResult};
use rusqlite::{OptionalExtension, params};

#[derive(Default, Debug)]
pub struct SavedInstruction {
    pub body: String,
    pub revision: i64,
}

impl Store {
    pub fn saved_instruction(&self, project_id: Option<&str>) -> StoreResult<SavedInstruction> {
        Ok(self
            .conn
            .query_row(
                "SELECT body,revision FROM saved_instructions WHERE project_id IS ?1",
                [project_id],
                |row| {
                    Ok(SavedInstruction {
                        body: row.get(0)?,
                        revision: row.get(1)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    /// 版が読み取り時と一致する場合だけ書き込む。0 は未登録。
    pub fn set_instruction(
        &self,
        project_id: Option<&str>,
        body: &str,
        expected: i64,
    ) -> StoreResult<bool> {
        let changed = if expected == 0 {
            self.conn.execute(
                "INSERT INTO saved_instructions(project_id,body,revision) VALUES (?1,?2,1)
                 ON CONFLICT DO NOTHING",
                params![project_id, body],
            )?
        } else {
            self.conn.execute(
                "UPDATE saved_instructions SET body=?2,revision=revision+1
                 WHERE project_id IS ?1 AND revision=?3",
                params![project_id, body, expected],
            )?
        };
        Ok(changed == 1)
    }
}
