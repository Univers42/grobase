use super::{
    dial::DialManager,
    error::backend,
    query::quote_ident,
    type_class::{classify, Class, Column},
    *,
};
use tokio::sync::RwLock;

pub(super) type Connection<'a> = bb8::PooledConnection<'a, DialManager>;

/// Caveat: a new CLR column under a cached star can abort nano until schema
/// reload or reconnect. Only rewritten reads can refresh on error 207.
#[derive(Default)]
pub(super) struct Catalog(RwLock<BTreeMap<String, Arc<[Column]>>>);

/// Keep the requested ID even without columns. Foreign object IDs can
/// collide with unrelated local IDs, so only resolve local bases.
/// SELECT can expose a column while hiding its type. Only CLR uses 240,
/// and the integer CASE needs a bit cast for the driver's bool decoder.
const COLUMNS: &str = "SELECT c.name, requested.id, c.user_type_id, c.system_type_id,
    CAST(COALESCE(t.is_assembly_type, CASE WHEN c.system_type_id = 240 THEN 1 ELSE 0 END) AS bit)
FROM (SELECT OBJECT_ID(@P1) AS id) AS requested
LEFT JOIN sys.synonyms s ON s.object_id = requested.id
LEFT JOIN sys.columns c ON c.object_id = CASE
    WHEN s.object_id IS NULL THEN requested.id
    WHEN PARSENAME(s.base_object_name, 4) IS NULL
     AND COALESCE(PARSENAME(s.base_object_name, 3), DB_NAME()) = DB_NAME()
    THEN OBJECT_ID(s.base_object_name)
END
LEFT JOIN sys.types t ON t.user_type_id = c.user_type_id
ORDER BY c.column_id";

fn missing() -> DataPlaneError {
    DataPlaneError::Backend {
        message: "incomplete SQL Server column metadata".into(),
    }
}

pub(super) fn facts(row: &tiberius::Row, start: usize) -> DataPlaneResult<(i32, Class)> {
    let user = row.try_get(start).map_err(backend)?.ok_or_else(missing)?;
    let system = row
        .try_get(start + 1)
        .map_err(backend)?
        .ok_or_else(missing)?;
    let assembly = row
        .try_get(start + 2)
        .map_err(backend)?
        .ok_or_else(missing)?;
    Ok((user, classify(user, system, assembly)))
}

/// Resolve diagnostic names independently of classification, including CLR aliases.
async fn native_name(conn: &mut Connection<'_>, user: i32) -> DataPlaneResult<String> {
    let row = conn
        .query("SELECT TYPE_NAME(@P1)", &[&user])
        .await
        .map_err(backend)?
        .into_row()
        .await
        .map_err(backend)?
        .ok_or_else(missing)?;
    Ok(row
        .try_get::<&str, _>(0)
        .map_err(backend)?
        .ok_or_else(missing)?
        .into())
}

impl Catalog {
    pub(super) async fn clear(&self) {
        self.0.write().await.clear();
    }

    pub(super) async fn get(&self, table: &str) -> Option<Arc<[Column]>> {
        self.0.read().await.get(table).cloned()
    }

    pub(super) async fn remove(&self, table: &str) {
        self.0.write().await.remove(table);
    }

    pub(super) async fn load(
        &self,
        conn: &mut Connection<'_>,
        table: &str,
    ) -> DataPlaneResult<Arc<[Column]>> {
        guarded!(conn, self, Some(table), self.inspect(conn, table))
    }

    async fn inspect(
        &self,
        conn: &mut Connection<'_>,
        table: &str,
    ) -> DataPlaneResult<Arc<[Column]>> {
        let target = quote_ident(table)?;
        let rows = conn
            .query(COLUMNS, &[&target])
            .await
            .map_err(backend)?
            .into_first_result()
            .await
            .map_err(backend)?;
        let object_id = rows
            .first()
            .ok_or_else(missing)?
            .try_get(1)
            .map_err(backend)?;
        let mut columns = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(name) = row.try_get::<&str, _>(0).map_err(backend)? else {
                continue;
            };
            let (user, class) = facts(&row, 2)?;
            let native = match class {
                Class::Plain => String::new(),
                Class::HierarchyPath => "hierarchyid".into(),
                Class::SpatialText if user == 129 => "geometry".into(),
                Class::SpatialText => "geography".into(),
                Class::Excluded if user == 98 => "sql_variant".into(),
                Class::Excluded => native_name(conn, user).await?,
            };
            columns.push(Column {
                name: name.into(),
                native,
                class,
            });
        }
        self.finish(table, object_id, columns).await
    }

    /// A missing target must reach SQL Server for error 208. The planner
    /// requires a nonempty plain slice to emit star, so never cache this marker.
    pub(super) async fn finish(
        &self,
        table: &str,
        object_id: Option<i32>,
        columns: Vec<Column>,
    ) -> DataPlaneResult<Arc<[Column]>> {
        if object_id.is_none() {
            return Ok(Arc::from([Column {
                name: String::new(),
                native: String::new(),
                class: Class::Plain,
            }]));
        }
        if columns.is_empty() {
            return Err(DataPlaneError::UnsupportedCapability {
                engine: "mssql".into(),
                capability: format!("column types for table {table} cannot be read; check metadata permissions and the local synonym target"),
            });
        }
        let columns: Arc<[Column]> = columns.into();
        self.0.write().await.insert(table.into(), columns.clone());
        Ok(columns)
    }
}

#[cfg(all(test, feature = "sqlite"))]
#[test]
fn catalog_hidden_type_facts() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    let projection = COLUMNS.split_once("FROM").unwrap().0;
    let sql = format!(
        "{projection} FROM (SELECT 'v' AS name, ?1 AS user_type_id, ?2 AS system_type_id) c
         CROSS JOIN (SELECT 1 AS id) requested
         LEFT JOIN (SELECT NULL AS system_type_id, NULL AS is_assembly_type) t ON 0"
    );
    for (user, system, expected) in [(257, 56, Class::Plain), (300, 240, Class::Excluded)] {
        let class = db
            .query_row(&sql, [user, system], |row| {
                Ok(classify(row.get(2)?, row.get(3)?, row.get(4)?))
            })
            .unwrap();
        assert_eq!(class, expected);
    }
}

#[cfg(test)]
#[test]
fn catalog_binds_synonym_and_resolves_local_base() {
    assert!(COLUMNS.contains("OBJECT_ID(@P1)"));
    assert!(COLUMNS.contains("sys.synonyms"));
    assert!(COLUMNS.contains("OBJECT_ID(s.base_object_name)"));
    assert!(COLUMNS.contains("PARSENAME(s.base_object_name, 3)"));
    assert!(!COLUMNS.contains("is_user_defined"));
    assert!(!COLUMNS.contains("is_table_type"));
}

#[cfg(test)]
impl Catalog {
    pub(super) fn seeded(columns: &[Column]) -> Self {
        Self(RwLock::new(BTreeMap::from([(
            "t".into(),
            Arc::from(columns),
        )])))
    }
}
