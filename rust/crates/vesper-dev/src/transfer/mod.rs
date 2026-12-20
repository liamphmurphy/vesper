//! Catalog-driven Postgres + blob archive export/import with optional chunked
//! Argon2id + AES-256-GCM (`VSPBENC1`) encryption.

pub mod crypto;
mod envelope;
pub mod export;
mod handover;
pub mod import;
pub mod manifest;
pub mod schema;

pub use crypto::{
    BACKUP_PASSWORD_SCOPE, CryptoError, ENCRYPTED_EXTENSION, EncryptWriter,
    decrypt_archive_to_temp, decrypt_stream, has_encrypted_magic, is_encrypted_file,
};
pub use envelope::{
    EnvelopeError, EnvelopeKeypair, HandoverEnvelope, MIN_PASSPHRASE_CHARS, seal as seal_handover,
};
pub use export::{Exporter, TransferError};
pub use handover::Handover;
pub use import::{Importer, inspect_archive_path, inspect_archive_path_with_password};
pub use manifest::{
    BucketEntry, FORMAT_VERSION, MANIFEST_NAME, Manifest, ObjectEntry, TableEntry, key_fingerprint,
};
pub use schema::{
    Column, DeferredKey, EXCLUDED, EXCLUDED_BLOB_PREFIXES, EXCLUDED_PREFIXES, Schema, Sequence,
    Table, discover, exclude_blob_reason, exclude_reason,
};

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::io::{Cursor, Write};

    use sqlx::Row;
    use tokio::io::AsyncReadExt;
    use uuid::Uuid;
    use vesper_core::blob;

    use super::*;
    use crypto::Aes256Gcm;
    use schema::{ForeignKey, load_order};

    #[test]
    fn aes256_gcm_matches_nist_sp800_38d_test_case_14() {
        // NIST SP 800-38D Test Case 14 (AES-256-GCM, 96-bit IV, 128-bit PT, empty AAD).
        let key: [u8; 32] = [0u8; 32];
        let nonce: [u8; 12] = [0u8; 12];
        let pt = [0u8; 16];
        let cipher = Aes256Gcm::new(&key);
        let sealed = cipher.seal(&nonce, &pt, &[]);
        assert_eq!(
            hex::encode(&sealed[..16]),
            "cea7403d4d606b6e074ec5d3baf39d18"
        );
        assert_eq!(
            hex::encode(&sealed[16..]),
            "d0d1c8a799996bf0265b98b5d48ab919"
        );
        let opened = cipher.open(&nonce, &sealed, &[]).expect("open");
        assert_eq!(opened, pt);
    }

    #[test]
    fn encrypt_decrypt_stream_roundtrip_and_tamper_detection() {
        let payload: Vec<u8> = (0..5000).map(|i| (i % 251) as u8).collect();
        let mut encrypted = Vec::new();
        {
            // Fast Argon2 parameters (1024 KiB, t=1, p=1) + 1024-byte chunks for unit speed.
            let mut ew =
                EncryptWriter::with_params(&mut encrypted, "correct-horse", 1024, 1, 1, 1024)
                    .expect("new encrypt writer");
            ew.write_all(&payload).expect("write");
            let _ = ew.finish().expect("finish");
        }
        assert!(has_encrypted_magic(&encrypted));

        let mut plain = Vec::new();
        decrypt_stream(&mut Cursor::new(&encrypted), &mut plain, "correct-horse").expect("decrypt");
        assert_eq!(plain, payload);

        // Wrong password fails with WrongPassword.
        let mut bad = Vec::new();
        let err = decrypt_stream(&mut Cursor::new(&encrypted), &mut bad, "wrong-pass")
            .expect_err("wrong password must fail");
        assert!(matches!(err, CryptoError::WrongPassword));

        // Truncated stream fails with CorruptArchive.
        let truncated = &encrypted[..encrypted.len() - 5];
        let err = decrypt_stream(&mut Cursor::new(truncated), &mut bad, "correct-horse")
            .expect_err("truncated must fail");
        assert!(matches!(err, CryptoError::CorruptArchive));

        // Trailing bytes after final chunk fail with CorruptArchive.
        let mut with_trailing = encrypted.clone();
        with_trailing.push(0x42);
        let err = decrypt_stream(&mut Cursor::new(&with_trailing), &mut bad, "correct-horse")
            .expect_err("trailing must fail");
        assert!(matches!(err, CryptoError::CorruptArchive));
    }

    #[test]
    fn load_order_breaks_source_cycle_before_downstream_leaves() {
        let tables: HashMap<String, Table> = [
            "workspaces",
            "chat_spaces",
            "chat_sessions",
            "projects",
            "tickets",
            "comments",
        ]
        .into_iter()
        .map(|n| {
            (
                n.to_string(),
                Table {
                    name: n.to_string(),
                    columns: Vec::new(),
                },
            )
        })
        .collect();

        let fks = vec![
            ForeignKey {
                name: "chat_spaces_workspace_id_fkey".into(),
                child: "chat_spaces".into(),
                parent: "workspaces".into(),
            },
            ForeignKey {
                name: "chat_spaces_coordinator_chat_id_fkey".into(),
                child: "chat_spaces".into(),
                parent: "chat_sessions".into(),
            },
            ForeignKey {
                name: "chat_sessions_space_id_fkey".into(),
                child: "chat_sessions".into(),
                parent: "chat_spaces".into(),
            },
            ForeignKey {
                name: "projects_space_id_fkey".into(),
                child: "projects".into(),
                parent: "chat_spaces".into(),
            },
            ForeignKey {
                name: "tickets_project_id_fkey".into(),
                child: "tickets".into(),
                parent: "projects".into(),
            },
            ForeignKey {
                name: "comments_ticket_id_fkey".into(),
                child: "comments".into(),
                parent: "tickets".into(),
            },
        ];

        let (order, deferred) = load_order(&tables, &fks);
        let pos: HashMap<&str, usize> = order
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), i))
            .collect();
        assert!(pos["workspaces"] < pos["projects"]);
        assert!(pos["projects"] < pos["tickets"]);
        assert!(pos["tickets"] < pos["comments"]);
        assert_eq!(deferred.len(), 1);
        assert!(deferred[0].table == "chat_sessions" || deferred[0].table == "chat_spaces");
    }

    #[tokio::test]
    async fn db_every_table_is_exported_or_excluded() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };

        let mut tx = db.pool.begin().await.expect("begin");
        let schema = discover(&mut tx).await.expect("discover");
        let rows = sqlx::query(
            r#"
            SELECT c.relname::text AS relname
            FROM pg_class c
            JOIN pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p') AND NOT c.relispartition
            "#,
        )
        .fetch_all(&mut *tx)
        .await
        .expect("list public tables");
        tx.rollback().await.expect("rollback");

        let exported: HashSet<&str> = schema.tables.iter().map(|t| t.name.as_str()).collect();
        let all_tables: HashSet<String> = rows
            .iter()
            .map(|r| r.try_get::<String, _>("relname").expect("relname"))
            .collect();

        for tbl in &all_tables {
            let in_exported = exported.contains(tbl.as_str());
            let in_excluded = schema.excluded.contains_key(tbl);
            assert!(
                in_exported ^ in_excluded,
                "table {tbl:?} must be in exactly one of exported or excluded"
            );
        }

        // Every table in EXCLUDED must have a non-empty reason.
        for &(name, reason) in EXCLUDED {
            assert!(
                !reason.trim().is_empty(),
                "excluded table {name} needs a reason"
            );
        }

        db.close().await;
    }

    #[tokio::test]
    async fn db_export_and_import_roundtrip_plain_and_encrypted() {
        let src_db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb src: {e}"),
        };
        let dst_db = vesper_db::testdb::new().await.expect("testdb dst");

        let ws_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO workspaces (id, name, slug) VALUES ($1, 'Transfer WS', 'transfer-ws')",
        )
        .bind(ws_id)
        .execute(&src_db.pool)
        .await
        .expect("insert ws");
        sqlx::query(
            "INSERT INTO users (id, workspace_id, email, name, initials, password_hash) VALUES ($1, $2, 'tr@test.local', 'Transfer', 'TR', 'x')",
        )
        .bind(user_id)
        .bind(ws_id)
        .execute(&src_db.pool)
        .await
        .expect("insert user");

        let src_blobs_dir = tempfile::tempdir().expect("src blobs dir");
        let dst_blobs_dir = tempfile::tempdir().expect("dst blobs dir");
        let src_blobs = blob::Store::with_dir(src_blobs_dir.path(), vec!["uploads".into()]);
        let dst_blobs = blob::Store::with_dir(dst_blobs_dir.path(), vec!["uploads".into()]);
        src_blobs.ensure_buckets().await.expect("ensure src bucket");
        src_blobs
            .put(
                "uploads",
                "hello.txt",
                Cursor::new(b"hello vesper".as_slice()),
                12,
                "text/plain",
            )
            .await
            .expect("put blob");

        let exporter = Exporter {
            pool: src_db.pool.clone(),
            blobs: src_blobs,
            app_version: "test-1.0".into(),
            secrets_key: "test-secret-key".into(),
            known_buckets: vec!["uploads".into()],
        };

        // 1. Plain zip export -> import roundtrip
        let mut zip_bytes = Vec::new();
        let manifest = exporter.export(&mut zip_bytes).await.expect("export plain");
        assert_eq!(manifest.format, FORMAT_VERSION);
        assert!(
            manifest
                .tables
                .iter()
                .any(|t| t.name == "workspaces" && t.rows == 1)
        );
        assert!(
            manifest
                .tables
                .iter()
                .any(|t| t.name == "users" && t.rows == 1)
        );
        assert_eq!(
            manifest.secrets_key_fingerprint,
            key_fingerprint("test-secret-key")
        );

        let importer = Importer {
            pool: dst_db.pool.clone(),
            blobs: blob::Store::with_dir(dst_blobs_dir.path(), vec!["uploads".into()]),
            secrets_key: "test-secret-key".into(),
            replace: false,
            drop_secrets: false,
        };
        importer
            .import_bytes(&zip_bytes, "")
            .await
            .expect("import plain");

        let ws_name: String = sqlx::query_scalar("SELECT name FROM workspaces WHERE id = $1")
            .bind(ws_id)
            .fetch_one(&dst_db.pool)
            .await
            .expect("verify ws");
        assert_eq!(ws_name, "Transfer WS");

        let mut obj = dst_blobs
            .get("uploads", "hello.txt")
            .await
            .expect("get imported blob");
        let mut content = Vec::new();
        obj.body.read_to_end(&mut content).await.expect("read blob");
        assert_eq!(content, b"hello vesper");

        // 2. Re-importing without replace must fail because target has data.
        assert!(importer.import_bytes(&zip_bytes, "").await.is_err());

        // 3. Re-importing with replace=true succeeds.
        let importer_replace = Importer {
            pool: dst_db.pool.clone(),
            blobs: dst_blobs,
            secrets_key: "test-secret-key".into(),
            replace: true,
            drop_secrets: false,
        };
        let mut encrypted = Vec::new();
        exporter
            .export_with_password(&mut encrypted, "test-only backup")
            .await
            .expect("export encrypted");
        assert!(has_encrypted_magic(&encrypted));
        importer_replace
            .import_bytes(&encrypted, "test-only backup")
            .await
            .expect("import encrypted with replace");

        src_db.close().await;
        dst_db.close().await;
    }

    #[tokio::test]
    async fn db_import_refuses_sealed_secrets_without_a_valid_envelope() {
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD;
        let (src_key, dst_key) = (b64.encode([1u8; 32]), b64.encode([2u8; 32]));

        let src_db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb src: {e}"),
        };
        let dst_db = vesper_db::testdb::new().await.expect("testdb dst");
        sqlx::query("INSERT INTO workspaces (id, name, slug) VALUES ($1, 'WS', 'ws')")
            .bind(Uuid::new_v4())
            .execute(&src_db.pool)
            .await
            .expect("insert ws");

        let dir = tempfile::tempdir().expect("blob dir");
        let exporter = Exporter {
            pool: src_db.pool.clone(),
            blobs: blob::Store::with_dir(dir.path(), Vec::new()),
            app_version: "test-1.0".into(),
            secrets_key: src_key.clone(),
            known_buckets: Vec::new(),
        };
        let mut zip_bytes = Vec::new();
        exporter.export(&mut zip_bytes).await.expect("export");
        let importer = Importer {
            pool: dst_db.pool.clone(),
            blobs: blob::Store::with_dir(dir.path(), Vec::new()),
            secrets_key: dst_key,
            replace: false,
            drop_secrets: false,
        };

        // No envelope: the target key can't read the source's sealed rows.
        assert!(importer.import_bytes(&zip_bytes, "").await.is_err());

        // A wrong passphrase never produces a Handover, so there is nothing to import with.
        let fp = key_fingerprint(&src_key);
        let target = EnvelopeKeypair::generate().expect("keypair");
        let env = seal_handover(
            &target.public_key_hex(),
            "correct horse battery",
            &src_key,
            &fp,
        )
        .expect("seal");
        assert!(target.open(&env, "wrong passphrase here", &fp).is_err());

        // An envelope proven against another fingerprint is refused by the importer.
        let other_fp = key_fingerprint(&b64.encode([3u8; 32]));
        let other_env = seal_handover(
            &target.public_key_hex(),
            "correct horse battery",
            &b64.encode([3u8; 32]),
            &other_fp,
        )
        .expect("seal other");
        let mismatched = target
            .open(&other_env, "correct horse battery", &other_fp)
            .expect("open other");
        let dir_path = tempfile::tempdir().expect("staging");
        zip::ZipArchive::new(Cursor::new(zip_bytes.as_slice()))
            .expect("open zip")
            .extract(dir_path.path())
            .expect("extract zip");
        assert!(
            importer
                .import_dir_with_handover(dir_path.path(), Some(&mismatched))
                .await
                .is_err()
        );

        let ws: i64 = sqlx::query_scalar("SELECT count(*) FROM workspaces")
            .fetch_one(&dst_db.pool)
            .await
            .expect("count");
        assert_eq!(ws, 0, "a refused import must leave nothing behind");

        src_db.close().await;
        dst_db.close().await;
    }

    #[tokio::test]
    async fn db_import_dir_streams_from_disk_and_rejects_corrupt_table() {
        let src_db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb src: {e}"),
        };
        let dst_db = vesper_db::testdb::new().await.expect("testdb dst");

        let ws_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO workspaces (id, name, slug) VALUES ($1, 'Stream WS', 'stream-ws')",
        )
        .bind(ws_id)
        .execute(&src_db.pool)
        .await
        .expect("insert ws");

        let src_blobs_dir = tempfile::tempdir().expect("src blobs dir");
        let dst_blobs_dir = tempfile::tempdir().expect("dst blobs dir");
        let src_blobs = blob::Store::with_dir(src_blobs_dir.path(), vec!["uploads".into()]);
        src_blobs.ensure_buckets().await.expect("ensure src bucket");
        let big_blob = vec![b'z'; 150 * 1024];
        src_blobs
            .put(
                "uploads",
                "big.bin",
                Cursor::new(big_blob.as_slice()),
                big_blob.len() as u64,
                "application/octet-stream",
            )
            .await
            .expect("put big blob");

        let exporter = Exporter {
            pool: src_db.pool.clone(),
            blobs: src_blobs,
            app_version: "test-1.0".into(),
            secrets_key: "test-secret-key".into(),
            known_buckets: vec!["uploads".into()],
        };
        let mut zip_bytes = Vec::new();
        exporter.export(&mut zip_bytes).await.expect("export");

        let staging = tempfile::tempdir().expect("staging dir");
        zip::ZipArchive::new(Cursor::new(zip_bytes.as_slice()))
            .expect("open zip")
            .extract(staging.path())
            .expect("extract zip");

        // 1. Streaming directory import round-trips tables and multi-chunk blobs.
        let importer = Importer {
            pool: dst_db.pool.clone(),
            blobs: blob::Store::with_dir(dst_blobs_dir.path(), vec!["uploads".into()]),
            secrets_key: "test-secret-key".into(),
            replace: false,
            drop_secrets: false,
        };
        importer
            .import_dir(staging.path())
            .await
            .expect("import_dir");

        let ws_name: String = sqlx::query_scalar("SELECT name FROM workspaces WHERE id = $1")
            .bind(ws_id)
            .fetch_one(&dst_db.pool)
            .await
            .expect("verify ws");
        assert_eq!(ws_name, "Stream WS");

        let mut obj = importer
            .blobs
            .get("uploads", "big.bin")
            .await
            .expect("get big blob");
        let mut got_blob = Vec::new();
        obj.body
            .read_to_end(&mut got_blob)
            .await
            .expect("read big blob");
        assert_eq!(got_blob, big_blob);

        // 2. Corrupting a staged CSV file fails checksum verification and leaves target untouched.
        let ws_csv = staging.path().join("db").join("workspaces.csv");
        std::fs::write(&ws_csv, b"corrupt").expect("corrupt csv");
        let importer_replace = Importer {
            pool: dst_db.pool.clone(),
            blobs: blob::Store::with_dir(dst_blobs_dir.path(), vec!["uploads".into()]),
            secrets_key: "test-secret-key".into(),
            replace: true,
            drop_secrets: false,
        };
        let err = importer_replace
            .import_dir(staging.path())
            .await
            .expect_err("corrupt csv should fail");
        assert!(err.to_string().contains("checksum mismatch"), "{err}");

        let still_there: String = sqlx::query_scalar("SELECT name FROM workspaces WHERE id = $1")
            .bind(ws_id)
            .fetch_one(&dst_db.pool)
            .await
            .expect("rollback kept original row");
        assert_eq!(still_there, "Stream WS");

        src_db.close().await;
        dst_db.close().await;
    }
}
