//! Integration tests for `vesper_dev::transfer` Go-compatible archive layout,
//! manifest inspection, encrypted archive round-trips, and optional live
//! Postgres export/import round-trip.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::Path;

use chrono::Utc;
use sha2::{Digest, Sha256};
use vesper_dev::transfer::{
    BucketEntry, Column, CryptoError, EncryptWriter, FORMAT_VERSION, MANIFEST_NAME, Manifest,
    ObjectEntry, TableEntry, TransferError, decrypt_archive_to_temp, has_encrypted_magic,
    inspect_archive_path, inspect_archive_path_with_password, is_encrypted_file, key_fingerprint,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Builds a synthetic Go-compatible `.zip` export archive in memory containing
/// `db/workspaces.csv`, `blobs/artifacts/hello.txt`, and `manifest.json`.
fn build_go_compatible_archive(secrets_key: &str) -> (Vec<u8>, Manifest, Vec<u8>, Vec<u8>) {
    let table_csv = b"00000000-0000-0000-0000-000000000001,Acme,acme\n".to_vec();
    let blob_data = b"hello from vesper archive\n".to_vec();

    let table_entry_name = "db/workspaces.csv".to_string();
    let blob_entry_name = "blobs/artifacts/hello.txt".to_string();

    let manifest = Manifest {
        format: FORMAT_VERSION,
        exported_at: Utc::now(),
        app_version: "0.1.0-test".to_string(),
        schema_version: 42,
        secrets_key_fingerprint: key_fingerprint(secrets_key),
        tables: vec![TableEntry {
            name: "workspaces".to_string(),
            columns: vec![
                Column {
                    name: "id".to_string(),
                    col_type: "uuid".to_string(),
                },
                Column {
                    name: "name".to_string(),
                    col_type: "text".to_string(),
                },
                Column {
                    name: "slug".to_string(),
                    col_type: "text".to_string(),
                },
            ],
            rows: 1,
            sha256: sha256_hex(&table_csv),
            entry: table_entry_name.clone(),
        }],
        buckets: vec![BucketEntry {
            name: "artifacts".to_string(),
            objects: vec![ObjectEntry {
                key: "hello.txt".to_string(),
                size: blob_data.len() as i64,
                sha256: sha256_hex(&blob_data),
                content_type: "text/plain".to_string(),
                entry: blob_entry_name.clone(),
            }],
        }],
    };

    let mut buf = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        zw.start_file(&table_entry_name, opts).expect("start table");
        zw.write_all(&table_csv).expect("write table");

        zw.start_file(&blob_entry_name, opts).expect("start blob");
        zw.write_all(&blob_data).expect("write blob");

        zw.start_file(MANIFEST_NAME, opts).expect("start manifest");
        let manifest_json = serde_json::to_vec_pretty(&manifest).expect("encode manifest");
        zw.write_all(&manifest_json).expect("write manifest");

        zw.finish().expect("finish zip");
    }

    (buf.into_inner(), manifest, table_csv, blob_data)
}

#[test]
fn go_compatible_zip_and_dir_manifest_roundtrip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (zip_bytes, expected, table_csv, blob_data) =
        build_go_compatible_archive("super-secret-key-32-bytes-value!");

    // 1. Write as .zip and inspect via inspect_archive_path.
    let zip_path = dir.path().join("backup.zip");
    fs::write(&zip_path, &zip_bytes).expect("write zip");
    assert!(!is_encrypted_file(&zip_path).expect("is_encrypted_file"));

    let inspected = inspect_archive_path(&zip_path).expect("inspect zip");
    assert_eq!(inspected.format, FORMAT_VERSION);
    assert_eq!(inspected.app_version, "0.1.0-test");
    assert_eq!(inspected.schema_version, 42);
    assert_eq!(
        inspected.secrets_key_fingerprint,
        expected.secrets_key_fingerprint
    );
    assert_eq!(inspected.secrets_key_fingerprint.len(), 32);
    assert_eq!(inspected.tables, expected.tables);
    assert_eq!(inspected.buckets, expected.buckets);

    // 2. Unpack into a directory and inspect via inspect_archive_path.
    let unpacked = dir.path().join("unpacked");
    fs::create_dir_all(unpacked.join("db")).expect("mkdir db");
    fs::create_dir_all(unpacked.join("blobs/artifacts")).expect("mkdir blobs");
    fs::write(unpacked.join("db/workspaces.csv"), &table_csv).expect("write csv");
    fs::write(unpacked.join("blobs/artifacts/hello.txt"), &blob_data).expect("write blob");
    fs::write(
        unpacked.join(MANIFEST_NAME),
        serde_json::to_vec_pretty(&expected).expect("json"),
    )
    .expect("write manifest");

    let inspected_dir = inspect_archive_path(&unpacked).expect("inspect dir");
    assert_eq!(inspected_dir.schema_version, 42);
    assert_eq!(inspected_dir.tables.len(), 1);
    assert_eq!(inspected_dir.buckets.len(), 1);
    assert_eq!(inspected_dir.buckets[0].objects[0].key, "hello.txt");
}

#[test]
fn encrypted_archive_roundtrip_and_password_checks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (zip_bytes, expected, table_csv, blob_data) = build_go_compatible_archive("");

    let mut enc_bytes = Vec::new();
    {
        let mut ew =
            EncryptWriter::new(&mut enc_bytes, "backup-passphrase").expect("EncryptWriter");
        ew.write_all(&zip_bytes).expect("write zip");
        let _ = ew.finish().expect("finish");
    }
    assert!(has_encrypted_magic(&enc_bytes));

    let enc_path = dir.path().join("backup.vesper.enc");
    fs::write(&enc_path, &enc_bytes).expect("write enc");
    assert!(is_encrypted_file(&enc_path).expect("is_encrypted_file"));

    // Missing password must fail with PasswordRequired.
    let err =
        inspect_archive_path_with_password(&enc_path, "").expect_err("empty password must fail");
    assert!(matches!(
        err,
        TransferError::Crypto(CryptoError::PasswordRequired)
    ));

    // Wrong password must fail with WrongPassword.
    let err = inspect_archive_path_with_password(&enc_path, "wrong-passphrase")
        .expect_err("wrong password must fail");
    assert!(matches!(
        err,
        TransferError::Crypto(CryptoError::WrongPassword)
    ));

    // Correct password inspects manifest cleanly.
    let inspected = inspect_archive_path_with_password(&enc_path, "backup-passphrase")
        .expect("inspect encrypted");
    assert_eq!(inspected.schema_version, expected.schema_version);
    assert_eq!(inspected.tables, expected.tables);
    assert_eq!(inspected.buckets, expected.buckets);

    // Decrypt to temp and verify zip entries byte-for-byte.
    let dec_temp =
        decrypt_archive_to_temp(&enc_path, "backup-passphrase").expect("decrypt_archive_to_temp");
    let file = fs::File::open(Path::new(&dec_temp)).expect("open decrypted");
    let mut archive = ZipArchive::new(file).expect("open zip");

    let mut got_csv = Vec::new();
    archive
        .by_name("db/workspaces.csv")
        .expect("table entry")
        .read_to_end(&mut got_csv)
        .expect("read csv");
    assert_eq!(got_csv, table_csv);

    let mut got_blob = Vec::new();
    archive
        .by_name("blobs/artifacts/hello.txt")
        .expect("blob entry")
        .read_to_end(&mut got_blob)
        .expect("read blob");
    assert_eq!(got_blob, blob_data);
}

#[test]
fn key_fingerprint_is_deterministic_and_empty_for_blank() {
    assert_eq!(key_fingerprint(""), "");
    assert_eq!(key_fingerprint("   "), "");
    let fp1 = key_fingerprint("my-secret-key");
    let fp2 = key_fingerprint("  my-secret-key  ");
    assert_eq!(fp1, fp2);
    assert_eq!(fp1.len(), 32);
    assert_ne!(fp1, key_fingerprint("other-secret-key"));
}

#[tokio::test]
async fn live_postgres_export_import_roundtrip_if_configured() {
    let Ok(db_url) = std::env::var("TEST_DATABASE_URL") else {
        // Gracefully skip when no Postgres test database is configured.
        return;
    };
    if db_url.trim().is_empty() {
        return;
    }

    let pool = vesper_db::open(&db_url, std::time::Duration::from_secs(15))
        .await
        .expect("open TEST_DATABASE_URL");
    vesper_db::migrate(&pool, &db_url)
        .await
        .expect("migrate test db");

    let blob_dir = tempfile::tempdir().expect("blob tempdir");
    let blob_cfg = vesper_core::config::BlobConfig {
        dir: blob_dir.path().to_path_buf(),
        buckets: vec!["artifacts".to_string()],
        artifact_bucket: "artifacts".to_string(),
    };
    let blobs = vesper_core::blob::Store::new(&blob_cfg);
    blobs.ensure_buckets().await.expect("ensure buckets");

    let exporter = vesper_dev::transfer::Exporter {
        pool: pool.clone(),
        blobs,
        app_version: "0.1.0-roundtrip".to_string(),
        secrets_key: String::new(),
        known_buckets: vec!["artifacts".to_string()],
    };

    let mut archive_bytes = Vec::new();
    let manifest = exporter
        .export(&mut archive_bytes)
        .await
        .expect("export live db");
    assert_eq!(manifest.format, FORMAT_VERSION);
    assert!(manifest.schema_version > 0);

    let importer = vesper_dev::transfer::Importer {
        pool: pool.clone(),
        blobs: vesper_core::blob::Store::new(&blob_cfg),
        secrets_key: String::new(),
        replace: true,
        drop_secrets: false,
    };
    importer
        .import_bytes(&archive_bytes, "")
        .await
        .expect("import live db");
    pool.close().await;
}
