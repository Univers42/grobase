use super::catalog::Catalog;
use super::*;
use bb8::ManageConnection;
use std::sync::atomic::{AtomicUsize, Ordering};

struct FakeDial(Arc<AtomicUsize>);

#[async_trait]
impl ManageConnection for FakeDial {
    type Connection = panic_guard::Client<usize>;
    type Error = std::io::Error;

    async fn connect(&self) -> Result<Self::Connection, Self::Error> {
        Ok(panic_guard::Client::new(
            self.0.fetch_add(1, Ordering::SeqCst),
            "warehouse".into(),
        ))
    }

    async fn is_valid(&self, _: &mut Self::Connection) -> Result<(), Self::Error> {
        Ok(())
    }

    fn has_broken(&self, conn: &mut Self::Connection) -> bool {
        conn.has_broken()
    }
}

async fn query(id: usize) -> DataPlaneResult<usize> {
    tokio::task::yield_now().await;
    assert_ne!(id, 0, "driver panic");
    Ok(id)
}

#[tokio::test]
async fn panic_reports_mount_invalidates_table_and_redials() {
    let catalog = Catalog::seeded(&[]);
    let dials = Arc::new(AtomicUsize::new(0));
    let pool = Pool::builder()
        .max_size(1)
        .build_unchecked(FakeDial(dials.clone()));
    let mut conn = pool.get().await.unwrap();
    assert!(catalog.get("t").await.is_some());
    let result = guarded!(conn, &catalog, Some("t"), query(**conn));
    assert!(conn.has_broken());
    let message = result.unwrap_err().to_string();
    assert!(message.contains("warehouse"));
    assert!(message.contains("column type not supported by the SQL Server driver"));
    assert!(catalog.get("t").await.is_none());
    drop(conn);
    let conn = pool.get().await.unwrap();
    assert_eq!(dials.load(Ordering::SeqCst), 2);
    assert_eq!(query(**conn).await.unwrap(), 1);
}

#[tokio::test]
async fn raw_panic_clears_catalog_but_normal_errors_preserve_it() {
    let catalog = Catalog::seeded(&[]);
    let mut conn = panic_guard::Client::new(0, "warehouse".into());
    let ordinary: DataPlaneResult<()> = guarded!(conn, &catalog, None, async {
        Err(DataPlaneError::Backend {
            message: "ordinary error".into(),
        })
    });
    assert!(ordinary.unwrap_err().to_string().contains("ordinary error"));
    assert!(!conn.has_broken());
    assert!(catalog.get("t").await.is_some());
    let error = guarded!(conn, &catalog, None, query(*conn)).unwrap_err();
    assert!(error.to_string().contains("warehouse"));
    assert!(conn.has_broken());
    assert!(catalog.get("t").await.is_none());
}
