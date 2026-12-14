/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   error.rs                                           :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:27:44 by dlesieur          #+#    #+#             */
/*   Updated: 2026/10/29 23:10:00 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! Mongo error classification: server code 13 (Unauthorized) becomes
//! `PermissionDenied` by number only; everything else keeps the message-based
//! mapping to `Conflict` / `InvalidRequest` / `Backend`.

use data_plane_core::DataPlaneError;

pub(super) fn mongo_err(e: mongodb::error::Error) -> DataPlaneError {
    classify_error(e, classify_mongo_message)
}

fn classify_error(
    error: mongodb::error::Error,
    fallback: fn(String) -> DataPlaneError,
) -> DataPlaneError {
    use mongodb::error::{ErrorKind, WriteFailure};

    let code = match error.kind.as_ref() {
        ErrorKind::Command(command) => Some(command.code),
        ErrorKind::Write(WriteFailure::WriteError(write)) => Some(write.code),
        ErrorKind::Write(WriteFailure::WriteConcernError(concern)) => Some(concern.code),
        _ => None,
    };
    let detail = format!("mongo backend: {error}");
    classify_code(code, &detail).unwrap_or_else(|| fallback(detail))
}

fn classify_code(code: Option<i32>, detail: &str) -> Option<DataPlaneError> {
    (code == Some(13)).then(|| crate::permission_denied("mongodb", 13, detail))
}

/// A `$jsonSchema` rejection (server code 121) — the one write error a type
/// coercion can cure.
pub(super) fn is_validation_failure(e: &mongodb::error::Error) -> bool {
    use mongodb::error::{ErrorKind, WriteFailure};
    matches!(&*e.kind, ErrorKind::Write(WriteFailure::WriteError(w)) if w.code == 121)
}

/// Pure classifier behind [`mongo_err`] (testable without a driver error).
/// `$jsonSchema` validator rejections (server code 121 DocumentValidation-
/// Failure, "Document failed validation") and duplicate `_id` inserts (E11000
/// duplicate key) are the CALLER's fault — their values don't fit the
/// declared contract — so they map to 409 Conflict, not an engine 5xx (which
/// would make outbox clients retry a write that can never succeed).
fn classify_mongo_message(message: String) -> DataPlaneError {
    let lower = message.to_lowercase();
    if lower.contains("document failed validation")
        || lower.contains("documentvalidationfailure")
        || lower.contains("duplicate key error")
    {
        return DataPlaneError::Conflict { message };
    }
    DataPlaneError::Backend { message }
}

/// DDL-path error classifier (additive — the query path keeps [`mongo_err`]):
/// `createCollection` on an existing namespace is the caller's conflict
/// (409), and dropping / modifying a namespace that doesn't exist is a client
/// error (400), not an engine failure.
pub(super) fn mongo_ddl_err(e: mongodb::error::Error) -> DataPlaneError {
    classify_error(e, classify_mongo_ddl_message)
}

/// Pure message classifier behind [`mongo_ddl_err`] (testable without a
/// driver error). The server's NamespaceExists / NamespaceNotFound errors
/// carry these tokens in their message.
fn classify_mongo_ddl_message(message: String) -> DataPlaneError {
    let lower = message.to_lowercase();
    if lower.contains("already exists") || lower.contains("namespaceexists") {
        return DataPlaneError::Conflict { message };
    }
    if lower.contains("ns not found") || lower.contains("namespacenotfound") {
        return DataPlaneError::InvalidRequest { message };
    }
    DataPlaneError::Backend { message }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_denial_precedes_duplicate_key_message() {
        use mongodb::error::{Error, ErrorKind, WriteFailure};

        let write = serde_json::from_value(serde_json::json!({
            "code": 13, "errmsg": "duplicate key error"
        }))
        .unwrap();
        let error = Error::from(ErrorKind::Write(WriteFailure::WriteError(write)));
        assert!(matches!(
            mongo_err(error),
            DataPlaneError::PermissionDenied {
                engine: "mongodb",
                code: 13
            }
        ));
    }

    #[test]
    fn only_server_code_13_denies_access() {
        use mongodb::error::{Error, ErrorKind};

        for classify in [mongo_err, mongo_ddl_err] {
            for code in [13, 18, 121, 11000] {
                let command = serde_json::from_value(serde_json::json!({
                    "code": code, "codeName": "Unknown", "errmsg": "Unauthorized"
                }))
                .unwrap();
                let result = classify(Error::from(ErrorKind::Command(command)));
                assert!(matches!(
                    (code, result),
                    (
                        13,
                        DataPlaneError::PermissionDenied {
                            engine: "mongodb",
                            code: 13
                        }
                    ) | (18 | 121 | 11000, DataPlaneError::Backend { .. })
                ));
            }
            assert!(matches!(
                classify(Error::custom("Unauthorized")),
                DataPlaneError::Backend { .. }
            ));
        }
    }

    #[test]
    fn validator_rejections_classify_as_conflict() {
        // `$jsonSchema` says no → the caller's values don't fit the declared
        // contract: 409, never an opaque 502 (verified live before the fix).
        let validation = classify_mongo_message(
            "mongo backend: WriteError { code: 121, message: \"Document failed validation\" }"
                .into(),
        );
        assert!(
            matches!(validation, DataPlaneError::Conflict { .. }),
            "{validation:?}"
        );
        let dup = classify_mongo_message(
            "mongo backend: E11000 duplicate key error collection: activity.notes".into(),
        );
        assert!(matches!(dup, DataPlaneError::Conflict { .. }), "{dup:?}");
        let other = classify_mongo_message("mongo backend: connection reset".into());
        assert!(matches!(other, DataPlaneError::Backend { .. }), "{other:?}");
    }

    #[test]
    fn mongo_ddl_error_classifier_maps_namespace_errors() {
        // Pure classification by message (the live errors carry these tokens).
        assert!(matches!(
            classify_mongo_ddl_message("Collection already exists. NS: db.t".into()),
            DataPlaneError::Conflict { .. }
        ));
        assert!(matches!(
            classify_mongo_ddl_message("Command failed: ns not found".into()),
            DataPlaneError::InvalidRequest { .. }
        ));
        assert!(matches!(
            classify_mongo_ddl_message("socket closed".into()),
            DataPlaneError::Backend { .. }
        ));
    }

    // ── classify_mongo_message: validation + duplicate-key → Conflict ─────────

    #[test]
    fn classify_mongo_message_full_matrix() {
        for conflict in [
            "Document failed validation",
            "DocumentValidationFailure: schema mismatch",
            "E11000 duplicate key error collection: db.t",
        ] {
            assert!(
                matches!(
                    classify_mongo_message(conflict.into()),
                    DataPlaneError::Conflict { .. }
                ),
                "{conflict:?} → Conflict"
            );
        }
        for backend in [
            "connection timed out",
            "not master",
            "server selection error",
        ] {
            assert!(
                matches!(
                    classify_mongo_message(backend.into()),
                    DataPlaneError::Backend { .. }
                ),
                "{backend:?} → Backend"
            );
        }
    }
}
