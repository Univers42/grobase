use super::*;
use data_plane_core::DataOperation;

async fn rejection(input: &str) -> String {
    let req = Request::builder()
        .header("content-type", "application/json")
        .body(Body::from(input.to_owned()))
        .unwrap();
    let Err(response) = QueryBody::<DataOperation>::from_request(req, &()).await else {
        panic!("unexpected success")
    };
    assert_eq!(response.status(), 422);
    String::from_utf8(
        axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

#[tokio::test]
async fn sqlite_parse_golden() {
    if std::env::var_os("GB_PARSE_CHILD").is_none() {
        for flag in ["0", "1"] {
            assert!(std::process::Command::new(std::env::current_exe().unwrap())
                .arg("sqlite_parse_golden")
                .env("GB_PARSE_CHILD", "1")
                .env("DATA_PLANE_WINDOW", flag)
                .status()
                .unwrap()
                .success());
        }
        return;
    }
    let enabled = std::env::var("DATA_PLANE_WINDOW").unwrap() == "1";
    assert_eq!(
        data_plane_core::EngineCapabilities::sqlite().window,
        enabled
    );
    let prefix = "Failed to deserialize the JSON body into the target type: op: unknown variant";
    let kinds = "`list`, `get`, `insert`, `update`, `delete`, `upsert`, `batch`, `aggregate`";
    if enabled {
        let error = "Failed to deserialize the JSON body into the target type: unknown variant";
        assert_eq!(
            rejection(r#"{"op":"truncate"}"#).await,
            format!("{error} `truncate`, expected one of {kinds}, `window`, `changes`, `seek_index` at line 1 column 17")
        );
    } else {
        assert_eq!(
            rejection(r#"{"op":"truncate"}"#).await,
            format!("{prefix} `truncate`, expected one of {kinds} at line 1 column 16")
        );
        assert_eq!(
            rejection(r#"{"op":"window","resource":"t","limit":1}"#).await,
            format!("{prefix} `window`, expected one of {kinds} at line 1 column 14")
        );
    }
}
