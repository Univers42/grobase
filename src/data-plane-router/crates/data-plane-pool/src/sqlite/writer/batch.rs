use super::super::exec::query_rows;
use super::*;
use data_plane_core::{BatchItemOutcome, BatchItemStatus};

/// The atomic-batch contract inside the group: all items or none. The caller
/// (`process_in_savepoint`) rolls the enclosing savepoint back on Err, which
/// undoes every item executed before the poison one.
pub(super) fn run_batch_in_savepoint(
    conn: &Connection,
    plans: &[(SqlPlan, String)],
    errors: &mut journal::GroupErrors,
) -> DataPlaneResult<BatchSummary> {
    let mut items: Vec<BatchItemOutcome> = Vec::with_capacity(plans.len());
    for (idx, (plan, _kind)) in plans.iter().enumerate() {
        super::super::window::guard_write(conn, &plan.guard)?;
        let res = if plan.returns_rows {
            query_rows(conn, &plan.sql, &plan.params).map(|_| 0u64)
        } else {
            exec_write(conn, &plan.sql, &plan.params)
        };
        match res {
            Ok(affected) => items.push(BatchItemOutcome {
                index: idx as u32,
                status: BatchItemStatus::Ok,
                affected_rows: affected,
                error: None,
            }),
            Err(e) => {
                return Err(DataPlaneError::prefix_message(
                    &format!("batch item {idx}: "),
                    errors.statement(e),
                ))
            }
        }
    }
    Ok(BatchSummary {
        atomic: true,
        items,
    })
}
