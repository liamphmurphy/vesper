//! Migrates `DATABASE_URL` with the Rust migrator (used by
//! `tests/goose_parity.sh`). `MIGRATE_TO=<version>` stops at that version.

use std::time::Duration;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("DATABASE_URL")?;
    let pool = vesper_db::open(&url, Duration::from_secs(30)).await?;
    match std::env::var("MIGRATE_TO") {
        Ok(v) => vesper_db::migrate_to(&pool, v.parse()?).await?,
        Err(_) => vesper_db::migrate(&pool, &url).await?,
    }
    println!("version {}", vesper_db::version(&pool).await?);
    pool.close().await;
    Ok(())
}
