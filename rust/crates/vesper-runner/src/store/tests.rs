use super::models::GENERATED_SCHEMA;
use std::collections::BTreeMap;
use vesper_db::testdb;

/// models.rs is generated from the migrated schema; a migration that changes
/// one of its tables needs `cargo run --manifest-path rust/Cargo.toml -p xtask -- gen-runner-store-models` rerun.
#[tokio::test]
async fn models_match_the_migrated_schema() {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("{e}"),
    };
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text, udt_name::text, is_nullable::text \
         FROM information_schema.columns WHERE table_schema = 'public' \
         ORDER BY table_name, ordinal_position",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let mut live: BTreeMap<&str, Vec<(&str, &str, bool)>> = BTreeMap::new();
    for (table, column, udt, nullable) in &rows {
        live.entry(table.as_str()).or_default().push((
            column.as_str(),
            udt.as_str(),
            nullable == "YES",
        ));
    }
    for (table, generated) in GENERATED_SCHEMA {
        assert_eq!(
            live.get(table).map(Vec::as_slice),
            Some(*generated),
            "{table} changed; rerun `cargo run --manifest-path rust/Cargo.toml -p xtask -- gen-runner-store-models`"
        );
    }
}
