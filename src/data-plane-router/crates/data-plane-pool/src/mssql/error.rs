/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   error.rs                                           :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:27:29 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:27:31 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

//! Backend-error classification: map tiberius server messages to the right
//! `DataPlaneError` (constraint violations and rejected values → client 409).

use super::*;

// Caveat: localized or differently quoted 6522 routine headers can leave type faults as 502.
pub(super) fn is_client_value_error(code: u32, message: &str) -> bool {
    match code {
        // Date and time conversions.
        241 | 242 | 295 => true,
        // Numeric, money, binary and uniqueidentifier conversions.
        245 | 8114 | 257 | 235 | 293 | 8169 => true,
        // String or binary truncation.
        2628 | 8152 => true,
        // Arithmetic and conversion overflow.
        220 | 244 | 248 | 8115 => true,
        // CLR failures also cover user procedures, so match only the named type routine.
        6522 => message
            .to_ascii_lowercase()
            .split_once("user-defined routine or aggregate \"")
            .and_then(|(_, tail)| tail.split_once('"'))
            .is_some_and(|(name, _)| matches!(name, "hierarchyid" | "geography" | "geometry")),
        _ => false,
    }
}

pub(super) fn backend<E: std::fmt::Display + 'static>(e: E) -> DataPlaneError {
    if let Some(tiberius::error::Error::Server(token)) =
        (&e as &dyn std::any::Any).downcast_ref::<tiberius::error::Error>()
    {
        return server_error(token.code(), token.message(), &e);
    }
    message_error(e.to_string())
}

fn server_error(code: u32, message: &str, display: impl std::fmt::Display) -> DataPlaneError {
    if matches!(code, 229 | 230 | 262 | 300) {
        return crate::permission_denied("sqlserver", code, message);
    }
    if is_client_value_error(code, message) {
        return DataPlaneError::Conflict {
            message: message.to_string(),
        };
    }
    if code == 6522 {
        return DataPlaneError::Backend {
            message: format!("mssql backend: {display}"),
        };
    }
    message_error(display.to_string())
}

fn message_error(msg: String) -> DataPlaneError {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("unique")
        || lower.contains("duplicate key")
        || lower.contains("primary key")
        || lower.contains("foreign key")
        || lower.contains("cannot insert the value null")
        || lower.contains("constraint")
    {
        DataPlaneError::Conflict {
            message: format!("mssql constraint: {msg}"),
        }
    } else {
        DataPlaneError::Backend {
            message: format!("mssql backend: {msg}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlserver_permission_codes() {
        for code in [229, 230, 262, 300, 297, 4060, 916, 18456] {
            let err = server_error(code, "229 denied", "229 denied");
            if matches!(code, 297 | 4060 | 916 | 18456) {
                assert!(matches!(err, DataPlaneError::Backend { .. }));
            } else {
                assert!(matches!(err, DataPlaneError::PermissionDenied { .. }));
                assert_eq!(err.to_string(), format!("the database login lacks a privilege for this table or row (sqlserver {code})"));
            }
        }
    }

    #[test]
    fn rejected_column_values_conflict() {
        for (code, message) in [
            (245, "Conversion failed converting nvarchar to tinyint"),
            (245, "Conversion failed converting nvarchar to bit"),
            (8114, "Error converting data type nvarchar to numeric."),
            (
                257,
                "Implicit conversion from nvarchar to binary is not allowed.",
            ),
            (
                257,
                "Implicit conversion from nvarchar to varbinary is not allowed.",
            ),
            (235, "Cannot convert a char value to money."),
            (293, "Cannot convert char value to smallmoney."),
            (8169, "Conversion failed converting to uniqueidentifier."),
            (2628, "String or binary data would be truncated"),
            (8152, "String or binary data would be truncated"),
            (220, "Arithmetic overflow"),
            (244, "Conversion overflow"),
            (248, "Conversion overflow"),
        ] {
            let error = server_error(code, message, message);
            assert!(matches!(error, DataPlaneError::Conflict { .. }), "{code}");
        }
    }

    #[test]
    fn only_type_routines_conflict_for_clr_errors() {
        for routine in ["hierarchyid", "geography", "geometry", "Geometry"] {
            let message = format!(
                "A .NET Framework error occurred during execution of user-defined routine or aggregate \"{routine}\"."
            );
            let error = server_error(6522, &message, &message);
            assert!(
                matches!(error, DataPlaneError::Conflict { .. }),
                "{error:?}"
            );
        }
    }

    #[test]
    fn deadlock_and_user_clr_errors_stay_backend() {
        for (code, message) in [
            (1205, "Transaction was deadlocked"),
            (
                6522,
                "user-defined routine or aggregate \"save_geometry\": geography failed",
            ),
            (
                6522,
                "user-defined routine or aggregate \"check_constraint\"",
            ),
        ] {
            let error = server_error(code, message, message);
            assert!(matches!(error, DataPlaneError::Backend { .. }), "{error:?}");
        }
    }

    // Note: tiberius::error::TokenError has pub(crate) fields and no public
    // constructor, so tiberius::error::Error::Server cannot be built in unit
    // tests outside tiberius; we test the error-number classifier directly.
    #[test]
    fn client_value_error_codes_map_to_conflict_and_others_do_not() {
        for code in [241, 242, 295, 8115] {
            assert!(
                is_client_value_error(code, ""),
                "expected {code} to map to Conflict"
            );
        }
        for code in [0, 18456, 547, 2601, 2627, 1205] {
            assert!(
                !is_client_value_error(code, ""),
                "expected {code} not to map as value error"
            );
        }
    }
}
