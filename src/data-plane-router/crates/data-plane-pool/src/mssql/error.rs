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
//! `DataPlaneError` (constraint violations → client 409, everything else 5xx).

use super::*;

pub(super) fn is_client_value_error(code: u32) -> bool {
    matches!(code, 241 | 242 | 295 | 8115)
}

pub(super) fn backend<E: std::fmt::Display + 'static>(e: E) -> DataPlaneError {
    if let Some(tiberius::error::Error::Server(token)) =
        (&e as &dyn std::any::Any).downcast_ref::<tiberius::error::Error>()
    {
        if is_client_value_error(token.code()) {
            return DataPlaneError::Conflict {
                message: token.message().to_string(),
            };
        }
    }
    let msg = e.to_string();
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
    use super::is_client_value_error;

    // Note: tiberius::error::TokenError has pub(crate) fields and no public
    // constructor, so tiberius::error::Error::Server cannot be built in unit
    // tests outside tiberius; we test the error-number classifier directly.
    #[test]
    fn client_value_error_codes_map_to_conflict_and_others_do_not() {
        for code in [241, 242, 295, 8115] {
            assert!(
                is_client_value_error(code),
                "expected {code} to map to Conflict"
            );
        }
        for code in [0, 18456, 547, 2601, 2627, 1205] {
            assert!(
                !is_client_value_error(code),
                "expected {code} not to map as value error"
            );
        }
    }
}
