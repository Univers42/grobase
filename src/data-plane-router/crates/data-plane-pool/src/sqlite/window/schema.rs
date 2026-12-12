use super::*;
use data_plane_core::Filter;

#[derive(Clone)]
pub(super) struct Column {
    pub name: String,
    pub native: String,
    not_null: bool,
    pk: u32,
}

pub(super) struct Table {
    pub name: String,
    pub cols: Vec<Column>,
    pub identity: Vec<String>,
    pub binary_tie: bool,
    pub has_rowid: bool,
}

pub(super) fn quote(name: &str) -> Result<String> {
    if name.contains('\0') {
        return Err(invalid("invalid identifier: remove NUL"));
    }
    Ok(format!("\"{}\"", name.replace('"', "\"\"")))
}

impl Table {
    /// Caveat: indexed filters and secondary orders also queue because the
    /// loaded schema cannot prove index coverage without another lookup.
    pub fn heavy(&self, opts: &serde_json::Value, filtered: bool) -> bool {
        if filtered || matches!(opts["count"].as_str(), Some("exact" | "estimate")) {
            return true;
        }
        let Some(order) = opts["order"].as_array() else {
            return true;
        };
        if order.is_empty() {
            return false;
        }
        let mut primary = self.cols.iter().filter(|column| column.pk > 0);
        primary.clone().count() != order.len()
            || primary.any(|column| {
                order
                    .get(column.pk as usize - 1)
                    .is_none_or(|term| term[0] != column.name || term[1] != order[0][1])
            })
    }

    /// Caveat: COLLATE in a DDL comment or quoted name also requests a
    /// binary tie-breaker. This may cost an extra sort but cannot skip rows.
    pub fn read(conn: &Connection, name: &str) -> Result<Self> {
        let info: Option<(bool, bool)> = conn
            .query_row(
                "SELECT p.wr,instr(upper(s.sql),'COLLATE')>0 FROM pragma_table_list p
                 JOIN main.sqlite_schema s ON s.name=p.name AND s.type='table'
                 WHERE p.schema='main' AND p.type='table' AND p.name=?
                 AND p.name NOT GLOB 'sqlite_*'",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(db)?;
        let (wr, collated) = info
            .ok_or_else(|| invalid("window_identity: choose an existing base table, not a view"))?;
        let cols = Self::columns(conn, name)?;
        let has_rowid = !wr
            && !cols
                .iter()
                .any(|col| col.name.eq_ignore_ascii_case("rowid"));
        let (identity, indexed_identity) = identity(conn, name, &cols, (wr, has_rowid))?;
        Ok(Self {
            name: format!("main.{}", quote(name)?),
            cols,
            identity,
            binary_tie: indexed_identity && collated,
            has_rowid,
        })
    }

    fn columns(conn: &Connection, name: &str) -> Result<Vec<Column>> {
        let sql = r#"SELECT name,type,"notnull",pk FROM pragma_table_xinfo(?,'main')
WHERE hidden!=1 ORDER BY cid"#;
        let mut stmt = conn.prepare(sql).map_err(db)?;
        let rows = stmt
            .query_map([name], |row| {
                Ok(Column {
                    name: row.get(0)?,
                    native: row.get(1)?,
                    not_null: row.get(2)?,
                    pk: row.get(3)?,
                })
            })
            .map_err(db)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db)
    }

    pub fn non_null(&self, name: &str) -> bool {
        self.cols
            .iter()
            .find(|col| col.name == name)
            .is_none_or(|col| col.not_null || (col.pk > 0 && self.identity.len() == 1))
    }

    pub fn column(&self, name: &str) -> Result<&Column> {
        let reserved = matches!(
            name.to_ascii_lowercase().as_str(),
            "rowid" | "_rowid_" | "oid" | "ctid" | "tableoid"
        );
        self.cols
            .iter()
            .find(|col| !reserved && col.name == name)
            .ok_or_else(|| invalid("window_column: choose a real column, excluding locators"))
    }

    pub fn validate(&self, filter: &Filter, depth: u8, left: &mut u8) -> Result<()> {
        if depth > 8 || *left == 0 {
            return Err(invalid("window_filter: reduce depth to 8 and nodes to 64"));
        }
        *left -= 1;
        match filter {
            Filter::And(items) | Filter::Or(items) => items
                .iter()
                .try_for_each(|item| self.validate(item, depth + 1, left)),
            Filter::Not(item) => self.validate(item, depth + 1, left),
            Filter::Cmp { field, .. }
            | Filter::In { field, .. }
            | Filter::Like { field, .. }
            | Filter::Between { field, .. }
            | Filter::IsNull { field, .. } => self.column(field).map(|_| ()),
        }
    }
}

/// Caveat: VACUUM may renumber rowid and concurrent writes can move a row
/// across a page boundary. Both empty-order traversal and tie-breaking
/// use rowid for display only.
fn identity(
    conn: &Connection,
    name: &str,
    cols: &[Column],
    (wr, has_rowid): (bool, bool),
) -> Result<(Vec<String>, bool)> {
    let mut pk: Vec<_> = cols.iter().filter(|col| col.pk > 0).collect();
    pk.sort_by_key(|col| col.pk);
    let mut keys: Vec<_> = pk.iter().map(|col| col.name.clone()).collect();

    let alias = pk.len() == 1
        && pk[0].native.eq_ignore_ascii_case("integer")
        && !conn
            .query_row::<bool, _, _>(
                "SELECT EXISTS(SELECT 1 FROM pragma_index_list(?,'main') WHERE origin='pk')",
                [name],
                |row| row.get(0),
            )
            .map_err(db)?;
    if alias {
        return Ok((keys, false));
    }
    if !pk.is_empty() && (wr || pk.iter().all(|col| col.not_null)) {
        return Ok((keys, true));
    }
    if let Some(unique) = unique_key(conn, name)? {
        keys.extend(unique);
        return Ok((keys, true));
    }
    if !has_rowid {
        return Err(invalid(
            "window_identity: no usable unshadowed locator; provide a NOT NULL unique key",
        ));
    }
    keys.push("rowid".into());
    Ok((keys, false))
}

fn unique_key(conn: &Connection, name: &str) -> Result<Option<Vec<String>>> {
    let sql = r#"SELECT idx.name FROM pragma_index_list(?1,'main') idx
WHERE idx."unique" AND NOT idx.partial AND NOT EXISTS (
SELECT 1 FROM pragma_index_xinfo(idx.name,'main') x
LEFT JOIN pragma_table_xinfo(?1,'main') c ON c.cid=x.cid
WHERE x.key AND (c.cid IS NULL OR NOT c."notnull"))
ORDER BY idx.name LIMIT 1"#;
    let index: Option<String> = conn
        .query_row(sql, [name], |row| row.get(0))
        .optional()
        .map_err(db)?;
    let Some(index) = index else { return Ok(None) };
    let mut stmt = conn
        .prepare("SELECT name FROM pragma_index_info(?,'main') ORDER BY seqno")
        .map_err(db)?;
    let rows = stmt.query_map([index], |row| row.get(0)).map_err(db)?;
    rows.collect::<rusqlite::Result<_>>().map(Some).map_err(db)
}
