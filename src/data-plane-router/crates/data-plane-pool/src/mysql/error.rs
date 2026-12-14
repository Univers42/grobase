/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   error.rs                                           :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:28:37 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:28:38 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! Backend-error classification: map server messages to the right
//! `DataPlaneError` (client 4xx vs engine 5xx), split by query vs DDL path.

use super::*;

pub(super) fn backend<E: std::fmt::Display + 'static>(e: E) -> DataPlaneError {
    classify_backend(e, false)
}

pub(super) fn ddl_backend<E: std::fmt::Display + 'static>(e: E) -> DataPlaneError {
    classify_backend(e, true)
}

/// Data exceptions and integrity violations cannot be fixed by retrying the same write.
fn classify_backend(error: impl std::fmt::Display + 'static, ddl: bool) -> DataPlaneError {
    let message = format!("mysql backend: {error}");
    if let Some(mysql_async::Error::Server(server)) =
        (&error as &dyn std::any::Any).downcast_ref::<mysql_async::Error>()
    {
        if matches!(server.code, 1142 | 1143 | 1044 | 1370) {
            return crate::permission_denied("mysql", server.code.into(), &server.message);
        }
        if server.state.starts_with("22") || server.state.starts_with("23") {
            return DataPlaneError::Conflict { message };
        }
    }
    classify_mysql_error(message, ddl)
}

/// Best-effort integrity-violation detection from the server message (the
/// generic helper only has the Display text): 1062 "Duplicate entry", 1452
/// foreign-key failure → a client error (409 Conflict), not an engine 5xx.
/// Truncation/cast errors (1265/1292/1366 — bad enum value, unparseable
/// date) and 1264 "Out of range" classify as Conflict on BOTH paths: on DDL
/// they mean the table's data conflicts with the requested type, on writes
/// they mean the caller's VALUE doesn't fit the column — either way the
/// caller's fault, and a 5xx would make outbox clients retry a write that
/// can never succeed.
pub(super) fn classify_mysql_error(message: String, ddl: bool) -> DataPlaneError {
    let lower = message.to_lowercase();
    if lower.contains("duplicate entry") || lower.contains("foreign key constraint fails") {
        return DataPlaneError::Conflict { message };
    }
    if lower.contains("data truncated")
        || lower.contains("truncated incorrect")
        || lower.contains("out of range value")
        || (lower.contains("incorrect") && lower.contains("value"))
    {
        return DataPlaneError::Conflict { message };
    }
    // 1054 "Unknown column" and 1146 "Table … doesn't exist" are deterministic
    // client/schema mistakes on both query and DDL paths (grobase#102) -> 400 InvalidRequest.
    if lower.contains("unknown column") || lower.contains("doesn't exist") {
        return DataPlaneError::InvalidRequest { message };
    }
    if ddl {
        // Schema-shape mistakes are deterministic client errors — a 5xx makes
        // outbox-style clients retry a request that can never succeed.
        // 1060 "Duplicate column name" / 1050 "Table … already exists" → 409;
        // 1091 "Can't DROP …; check that column/key exists" → 400.
        if lower.contains("duplicate column name") || lower.contains("already exists") {
            return DataPlaneError::Conflict { message };
        }
        if lower.contains("check that column/key exists") {
            return DataPlaneError::InvalidRequest { message };
        }
    }
    DataPlaneError::Backend { message }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mysql_permission_codes() {
        for ddl in [false, true] {
            for code in [1142, 1143, 1044, 1370, 1227, 1045] {
                let err = classify_backend(server_error(code, "42000", "1142 denied"), ddl);
                if matches!(code, 1227 | 1045) {
                    assert!(matches!(err, DataPlaneError::Backend { .. }));
                } else {
                    assert!(matches!(err, DataPlaneError::PermissionDenied { .. }));
                    assert_eq!(err.to_string(), format!("the database login lacks a privilege for this table or row (mysql {code})"));
                }
            }
        }
    }

    fn server_error(code: u16, state: &str, message: &str) -> mysql_async::Error {
        mysql_async::Error::Server(mysql_async::ServerError {
            code,
            state: state.into(),
            message: message.into(),
        })
    }

    #[test]
    fn rejected_column_values_conflict_on_both_paths() {
        for (code, state, message) in [
            (1406, "22001", "Data too long for column 'ch' at row 1"),
            (1406, "22001", "Data too long for column 'bin'"),
            (1406, "22001", "Data too long for column 'b8'"),
            (1406, "22001", "Data too long for column 'b1'"),
            (
                1416,
                "22003",
                "Cannot get geometry object from data you send to the GEOMETRY field",
            ),
            (3140, "22032", "Invalid JSON text"),
            (4025, "23000", "CONSTRAINT json_col failed"),
        ] {
            for classify in [backend, ddl_backend] {
                let error = classify(server_error(code, state, message));
                assert!(
                    matches!(error, DataPlaneError::Conflict { .. }),
                    "{error:?}"
                );
            }
        }
    }

    #[test]
    fn unrelated_server_errors_stay_backend_on_both_paths() {
        for classify in [backend, ddl_backend] {
            for error in [
                server_error(1205, "40001", "Lock wait timeout"),
                server_error(2013, "HY000", "Lost connection (22001)"),
            ] {
                assert!(matches!(classify(error), DataPlaneError::Backend { .. }));
            }
        }
    }
}
