use super::*;
use std::time::Instant;

pub(super) struct Scan {
    pub(super) stride: usize,
    budget: Duration,
}

#[derive(Default)]
struct Page {
    anchors: Vec<Value>,
    scanned: usize,
}

impl Scan {
    pub(super) fn parse(op: &DataOperation, opts: &Value) -> Result<Option<Self>> {
        if op.op != data_plane_core::DataOperationKind::SeekIndex {
            return Ok(None);
        }
        let stride = opts["stride"]
            .as_u64()
            .filter(|n| (64..=4096).contains(n))
            .ok_or_else(|| {
                invalid("seek_index stride missing or invalid; supply an integer from 64 to 4096")
            })?;
        let ms = opts["budget_ms"]
            .as_u64()
            .filter(|n| (10..=2000).contains(n))
            .ok_or_else(|| {
                invalid(
                    "seek_index budget_ms missing or invalid; supply an integer from 10 to 2000",
                )
            })?;
        Ok(Some(Self {
            stride: stride as usize,
            budget: Duration::from_millis(ms),
        }))
    }

    /// Caveat: SQLite can spend the entire budget sorting before the first
    /// stride. An empty unfinished page needs a larger budget or an index.
    /// Keep completed anchors even if the interrupt lands inside sqlite3_step.
    pub(super) fn read(&self, conn: &Connection, plan: &Plan) -> Result<Value> {
        let deadline = Instant::now() + self.budget;
        let mut page = Page::default();
        let (result, _) = interrupt_after(conn, self.budget, || {
            let mut statement = conn.prepare(&plan.sql).map_err(db)?;
            let mut rows = statement
                .query(params_from_iter(&plan.params))
                .map_err(db)?;
            self.step(&mut rows, plan, deadline, &mut page)
        })?;
        Ok(json!({"anchors":page.anchors,"scanned":page.scanned,"done":result?}))
    }

    /// Caveat: check every 64 rows (the minimum stride) to amortize clock
    /// reads. Blocking I/O or signing a large key can still overrun the budget.
    fn step(
        &self,
        rows: &mut rusqlite::Rows<'_>,
        plan: &Plan,
        deadline: Instant,
        page: &mut Page,
    ) -> Result<bool> {
        while page.anchors.len() < 4096 {
            if page.scanned.is_multiple_of(64) && Instant::now() >= deadline {
                return Ok(false);
            }
            let row = match rows.next() {
                Ok(Some(row)) => row,
                Ok(None) => return Ok(true),
                Err(err)
                    if err.sqlite_error_code()
                        == Some(rusqlite::ErrorCode::OperationInterrupted) =>
                {
                    return Ok(false)
                }
                Err(err) => return Err(db(err)),
            };
            page.scanned += 1;
            if page.scanned.is_multiple_of(self.stride) {
                page.anchors
                    .push(cells::edge(plan, cells::candidate(row, plan)?)?);
            }
        }
        Ok(false)
    }
}
