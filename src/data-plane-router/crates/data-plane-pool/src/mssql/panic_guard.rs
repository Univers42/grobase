use super::catalog::Catalog;
use data_plane_core::DataPlaneError;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

pub(super) struct Client<T> {
    inner: T,
    mount: Arc<str>,
    poisoned: bool,
}

impl<T> Client<T> {
    pub(super) fn new(inner: T, mount: Arc<str>) -> Self {
        Self {
            inner,
            mount,
            poisoned: false,
        }
    }

    pub(super) fn has_broken(&self) -> bool {
        self.poisoned
    }

    /// Raw SQL and batches can reference several tables without naming them up front.
    pub(super) async fn failed(
        &mut self,
        catalog: &Catalog,
        table: Option<&str>,
    ) -> DataPlaneError {
        self.poisoned = true;
        match table {
            Some(name) => catalog.remove(name).await,
            None => catalog.clear().await,
        }
        DataPlaneError::Backend {
            message: format!(
                "mount {}: query failed: column type not supported by the SQL Server driver. Omit the column or cast it to a supported type.",
                self.mount
            ),
        }
    }
}

impl<T> Deref for Client<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.inner
    }
}

impl<T> DerefMut for Client<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}

/// Keep the checkout alive until the query releases its mutable borrow and
/// the client is marked for disposal. A partial TDS stream cannot be reused.
macro_rules! guarded {
    ($conn:expr, $catalog:expr, $table:expr, $query:expr $(,)?) => {{
        use futures::FutureExt;
        let outcome = std::panic::AssertUnwindSafe($query).catch_unwind().await;
        match outcome {
            Ok(result) => result,
            Err(_) => Err($conn.failed($catalog, $table).await),
        }
    }};
}
