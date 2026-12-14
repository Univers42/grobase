use super::{
    catalog::Connection,
    error::backend,
    pool::MssqlPool,
    query::{build_plan, SqlPlan},
    type_class::Class,
    *,
};

pub(super) struct Prepared<'a> {
    op: &'a DataOperation,
    owner: Option<&'a str>,
    plan: SqlPlan,
    rewritten: bool,
}

impl MssqlPool {
    pub(super) async fn prepare<'a>(
        &self,
        op: &'a DataOperation,
        owner: Option<&'a str>,
    ) -> DataPlaneResult<Prepared<'a>> {
        let cols = match op.op {
            DataOperationKind::Delete => Arc::from([]),
            _ => match self.catalog.get(&op.resource).await {
                Some(cols) => cols,
                None => {
                    self.catalog
                        .load(&mut self.conn().await?, &op.resource)
                        .await?
                }
            },
        };
        let plan = build_plan(op, owner, &cols)?;
        let rewritten = plan.returns_rows && cols.iter().any(|col| col.class != Class::Plain);
        Ok(Prepared {
            op,
            owner,
            plan,
            rewritten,
        })
    }

    pub(super) async fn run_prepared(
        &self,
        conn: &mut Connection<'_>,
        prepared: &Prepared<'_>,
    ) -> DataPlaneResult<DataResult> {
        if !prepared.rewritten {
            return super::pool::run_plan(conn, &prepared.plan).await;
        }
        match read(conn, &prepared.plan).await {
            Err(tiberius::error::Error::Server(token)) if token.code() == 207 => {
                let op = prepared.op;
                self.catalog.remove(&op.resource).await;
                let cols = self.catalog.load(conn, &op.resource).await?;
                let plan = build_plan(op, prepared.owner, &cols)?;
                read(conn, &plan).await.map_err(backend)
            }
            result => result.map_err(backend),
        }
    }
}

pub(super) async fn read(
    conn: &mut Connection<'_>,
    plan: &SqlPlan,
) -> Result<DataResult, tiberius::error::Error> {
    let refs: Vec<&dyn ToSql> = plan
        .params
        .iter()
        .map(|param| param as &dyn ToSql)
        .collect();
    let rows = conn
        .query(&plan.sql, &refs)
        .await?
        .into_first_result()
        .await?;
    let affected = rows.len() as u64;
    Ok(DataResult::new(
        rows.into_iter().map(super::convert::row_to_json).collect(),
        affected,
    ))
}
