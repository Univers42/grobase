/* ************************************************************************** */
/*                                                                            */
/*                                                        :::      ::::::::   */
/*   error.rs                                           :+:      :+:    :+:   */
/*                                                    +:+ +:+         +:+     */
/*   By: dlesieur <dlesieur@student.42.fr>          +#+  +:+       +#+        */
/*                                                +#+#+#+#+#+   +#+           */
/*   Created: 2026/06/21 04:34:19 by dlesieur          #+#    #+#             */
/*   Updated: 2026/06/21 04:34:20 by dlesieur         ###   ########.fr       */
/*                                                                            */
/* ************************************************************************** */

use thiserror::Error;

pub type DataPlaneResult<T> = Result<T, DataPlaneError>;

#[derive(Debug, Error)]
pub enum DataPlaneError {
    #[error("SQLite window timed out waiting for heavy query capacity. Please retry later.")]
    WindowBusy,

    #[error("engine '{engine}' does not support requested capability '{capability}'")]
    UnsupportedCapability { engine: String, capability: String },

    /// The engine CAN serve this operation, but the tenant's package tier does
    /// not include it (the per-tenant capability mask narrowed it away).
    /// DISTINCT from `UnsupportedCapability` (the engine genuinely can't — 422):
    /// a tier denial is an authorization decision (403 Forbidden) — lifting it
    /// means upgrading the package, not changing the request.
    #[error("capability '{capability}' is not included in this tenant's package tier")]
    CapabilityGated { capability: String },

    #[error("mount '{mount_id}' was not found")]
    MountNotFound { mount_id: String },

    /// A circuit breaker for the mount is currently open after repeated connect
    /// failures (grobase#95). Answers 503 Service Unavailable with error code
    /// `mount_unreachable` without waiting for backend timeout.
    #[error("mount '{mount_id}' is unreachable")]
    MountUnreachable { mount_id: String },

    #[error("transaction '{tx_id}' was not found")]
    TransactionNotFound { tx_id: String },

    #[error("invalid identifier '{value}'")]
    InvalidIdentifier { value: String },

    #[error("credential for mount '{mount_id}' could not be resolved")]
    CredentialUnavailable { mount_id: String },

    /// A configured credential provider (Vault / adapter-registry) was reached
    /// but failed to return a usable credential (transport error, non-2xx, or a
    /// missing field in the response). Distinct from `CredentialUnavailable`,
    /// which means no source even produced an attempt (unknown provider /
    /// fail-closed). NEVER carries the DSN — only the provider name + mount id.
    #[error("credential provider '{provider}' failed for mount '{mount_id}'")]
    CredentialProviderFailed { provider: String, mount_id: String },

    #[error("the database login lacks a privilege for this table or row ({engine} {code})")]
    PermissionDenied { engine: &'static str, code: u32 },

    #[error("backend error: {message}")]
    Backend { message: String },

    /// An integrity-constraint violation (unique/primary key, foreign key,
    /// not-null, check) — the client's write conflicts with existing data or a
    /// declared constraint. A client error (409 Conflict), distinct from
    /// `Backend` (an engine/transport failure, 5xx).
    #[error("conflict: {message}")]
    Conflict { message: String },

    /// The request itself is malformed or violates a safety rule (empty mutation
    /// filter, no updatable columns, wrong `data` shape). A client error (4xx),
    /// distinct from `Backend` (an engine/transport failure, 5xx).
    #[error("invalid request: {message}")]
    InvalidRequest { message: String },

    #[error("{feature} is not implemented in the Rust shadow data plane yet")]
    NotImplemented { feature: String },

    /// OI12: a window error on a request the SQLite order index applies to,
    /// carrying the index's state so the error body can report it. Displays,
    /// and maps to a status, exactly as `inner` does.
    #[error("{inner}")]
    OrderIndex {
        inner: Box<DataPlaneError>,
        state: &'static str,
    },
}

impl DataPlaneError {
    /// Re-wraps an error's text with a context prefix (e.g. `batch item 3: `)
    /// while preserving the variant — and therefore the HTTP status the server
    /// maps it to. Variants whose payload is not free text pass through as-is.
    #[must_use]
    pub fn prefix_message(prefix: &str, err: DataPlaneError) -> DataPlaneError {
        match err {
            Self::Backend { message } => Self::Backend {
                message: format!("{prefix}{message}"),
            },
            Self::Conflict { message } => Self::Conflict {
                message: format!("{prefix}{message}"),
            },
            Self::InvalidRequest { message } => Self::InvalidRequest {
                message: format!("{prefix}{message}"),
            },
            Self::InvalidIdentifier { value } => Self::InvalidIdentifier {
                value: format!("{prefix}{value}"),
            },
            Self::NotImplemented { feature } => Self::NotImplemented {
                feature: format!("{prefix}{feature}"),
            },
            Self::OrderIndex { inner, state } => Self::OrderIndex {
                inner: Box::new(Self::prefix_message(prefix, *inner)),
                state,
            },
            other => other,
        }
    }

    /// The error a caller's status and message come from, and the order-index
    /// state to report beside it (OI12); `None` for every other error.
    #[must_use]
    pub fn order_index(&self) -> (&DataPlaneError, Option<&'static str>) {
        match self {
            Self::OrderIndex { inner, state } => (&**inner, Some(*state)),
            other => (other, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DataPlaneError;

    #[test]
    fn order_index_error_reads_as_its_inner_error() {
        let tagged = DataPlaneError::OrderIndex {
            inner: Box::new(DataPlaneError::WindowBusy),
            state: "waiting",
        };
        assert_eq!(tagged.to_string(), DataPlaneError::WindowBusy.to_string());
        let (inner, state) = tagged.order_index();
        assert!(matches!(inner, DataPlaneError::WindowBusy));
        assert_eq!(state, Some("waiting"));
        assert_eq!(DataPlaneError::WindowBusy.order_index().1, None);
    }
}
