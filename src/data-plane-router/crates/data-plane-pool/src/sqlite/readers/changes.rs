use super::*;

pub(super) struct Observer {
    conn: Arc<Mutex<Connection>>,
    identity: journal::Identity,
    nonce: uuid::Uuid,
}

impl ReaderPool {
    async fn observe(&self, identity: journal::Identity) -> DataPlaneResult<Observer> {
        let flags = self.inner.flags - OpenFlags::SQLITE_OPEN_CREATE;
        let conn = open_fresh(&self.inner.path, flags).await?;
        Ok(Observer {
            identity,
            nonce: uuid::Uuid::now_v7(),
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Pin one reader because data_version values from different handles cannot
    /// be compared. A fresh nonce invalidates old tokens on reopen or remount.
    /// Caveat: commits on the router writer and by other owners in the file
    /// also invalidate the token. Multiple commits between polls coalesce.
    pub(in crate::sqlite) async fn changes(
        &self,
        tenant: &str,
        owner: Option<&str>,
    ) -> DataPlaneResult<data_plane_core::DataResult> {
        use sha2::{Digest, Sha256};
        if self.inner.closed.load(Ordering::Relaxed) {
            return Err(closed());
        }
        let mut observer = self.observer.lock().await;
        let identity =
            journal::check(&self.inner.path, false).map_err(|err| journal::access_error(&err))?;
        if observer.as_ref().is_none_or(|old| old.identity != identity) {
            *observer = Some(self.observe(identity).await?);
        }
        let current = observer.as_ref().ok_or_else(closed)?;
        let version = current.version().await?;
        let token = Sha256::new()
            .chain_update(current.nonce.as_bytes())
            .chain_update(tenant.len().to_le_bytes())
            .chain_update(tenant)
            .chain_update(owner.unwrap_or_default())
            .chain_update(version.to_le_bytes())
            .finalize();
        Ok(data_plane_core::DataResult {
            rows: vec![serde_json::json!({"token":format!("{token:x}")})],
            affected_rows: 1,
            next_cursor: None,
            batch: None,
        })
    }
}

impl Observer {
    async fn version(&self) -> DataPlaneResult<i64> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            conn.lock()
                .map_err(change_error)?
                .query_row("PRAGMA main.data_version", [], |row| row.get(0))
                .map_err(change_error)
        })
        .await
        .map_err(change_error)?
    }
}

fn change_error(detail: impl std::fmt::Display) -> DataPlaneError {
    DataPlaneError::Backend {
        message: format!("SQLite data_version read failed: {detail}; check file access and retry"),
    }
}
