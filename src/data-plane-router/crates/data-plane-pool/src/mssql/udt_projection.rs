use super::{
    query::quote_ident,
    type_class::{Class, Column},
    *,
};

pub(super) fn projection(table: &str, columns: &[Column]) -> DataPlaneResult<String> {
    if !columns.is_empty() && columns.iter().all(|col| col.class == Class::Plain) {
        return Ok("*".into());
    }
    let mut expressions = Vec::new();
    for col in columns {
        let ident = quote_ident(&col.name)?;
        let expr = match col.class {
            Class::Plain => ident.clone(),
            Class::HierarchyPath => {
                format!("CASE WHEN {ident} IS NULL THEN NULL ELSE {ident}.ToString() END")
            }
            Class::SpatialText => format!(
                "CASE WHEN {ident} IS NULL THEN NULL ELSE \
                 CONCAT('SRID=', {ident}.STSrid, ';', {ident}.AsTextZM()) END"
            ),
            Class::Excluded => continue,
        };
        expressions.push(format!("{expr} AS {ident}"));
    }
    if expressions.is_empty() {
        return Err(DataPlaneError::UnsupportedCapability {
            engine: "mssql".into(),
            capability: format!("reading table {table} without readable columns"),
        });
    }
    Ok(expressions.join(", "))
}
