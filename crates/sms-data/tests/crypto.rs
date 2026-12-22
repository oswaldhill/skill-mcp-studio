use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;
use sms_contracts::{BackupIntegrity, ErrorCode};
use sms_data::crypto;
use sms_foundation::sha256_bytes;

fn cases() -> Value {
    serde_json::from_str(include_str!(
        "../../../fixtures/parity/data/data_cases.json"
    ))
    .unwrap()
}

fn schema2_fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../../fixtures/parity/data/icloud/schema2_v060.json"
    ))
    .unwrap()
}

#[test]
fn rust_ciphertext_decrypts_with_v060_and_openssl() {
    let cases = cases();
    let key = cases["public_test_vector_key_hex"].as_str().unwrap();
    let plaintext = "synthetic backup payload\nwith non-ascii: 配置\n";

    let ciphertext = crypto::encrypt_bytes(plaintext.as_bytes(), key).unwrap();
    assert!(ciphertext.ends_with('\n'));
    assert!(ciphertext
        .trim_end_matches('\n')
        .split('\n')
        .all(|line| line.len() <= crypto::BASE64_LINE_WIDTH));
    assert_eq!(
        crypto::decrypt_bytes(&ciphertext, key).unwrap(),
        plaintext.as_bytes()
    );

    // OpenSSL/v0.60 compatibility: decrypt the Rust-produced ciphertext with
    // the same `openssl enc -d -aes-256-cbc -pbkdf2 -base64` invocation used
    // by v0.60. Skip only when the optional CLI is unavailable on a runner.
    let mut child = match Command::new("openssl")
        .args([
            "enc",
            "-d",
            "-aes-256-cbc",
            "-pbkdf2",
            "-base64",
            "-pass",
            "env:SMS_DATA_TEST_KEY",
        ])
        .env("SMS_DATA_TEST_KEY", key)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => panic!("failed to launch openssl: {error}"),
    };
    child
        .stdin
        .take()
        .unwrap()
        .write_all(ciphertext.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "openssl failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, plaintext.as_bytes());
}

#[test]
fn fixed_openssl_parameters_and_base64_wrapping() {
    assert_eq!(crypto::OPENSSL_HEADER, b"Salted__");
    assert_eq!(crypto::SALT_BYTES, 8);
    assert_eq!(crypto::PBKDF2_ITERATIONS, 10_000);
    assert_eq!(crypto::ENC_KEY_BYTES, 32);
    assert_eq!(crypto::IV_BYTES, 16);
    assert_eq!(crypto::DERIVED_KEY_BYTES, 48);
    assert_eq!(crypto::BASE64_LINE_WIDTH, 64);
    assert_eq!(crypto::ENCRYPTION_ALG, "aes-256-cbc-pbkdf2");

    let salt = [0x5a_u8; crypto::SALT_BYTES];
    let ciphertext =
        crypto::encrypt_bytes_with_salt(b"0123456789abcdef", "synthetic-key", &salt).unwrap();
    let raw = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        ciphertext
            .chars()
            .filter(|character| !character.is_ascii_whitespace())
            .collect::<String>(),
    )
    .unwrap();
    assert_eq!(&raw[..8], b"Salted__");
    assert_eq!(&raw[8..16], &salt);
    assert_eq!((raw.len() - 16) % 16, 0);
    assert_eq!(crypto::extract_salt(&ciphertext).unwrap(), salt);

    let cases = cases();
    let fixture = schema2_fixture();
    let payload = fixture["payload"].as_str().unwrap();
    assert!(payload.ends_with('\n'));
    let fixture_salt =
        hex::decode(cases["v060_schema2_sample"]["salt_hex"].as_str().unwrap()).unwrap();
    assert_eq!(
        crypto::extract_salt(payload).unwrap().as_slice(),
        fixture_salt.as_slice()
    );
    assert_eq!(
        sha256_bytes(payload.as_bytes()),
        cases["v060_schema2_sample"]["payload_sha256"]
            .as_str()
            .unwrap()
    );
}

#[test]
fn hmac_vector_matches_fixture_and_detects_tampering() {
    let cases = cases();
    let fixture = schema2_fixture();
    let key = cases["public_test_vector_key_hex"].as_str().unwrap();
    let vector = &cases["icloud_crypto"]["v1_integrity"]["test_vector"];
    let salt_hex = vector["salt_hex"].as_str().unwrap();
    let mut salt = [0_u8; crypto::SALT_BYTES];
    salt.copy_from_slice(&hex::decode(salt_hex).unwrap());
    assert_eq!(
        hex::encode(crypto::derive_mac_key(key, &salt).unwrap()),
        vector["mac_key_hex"].as_str().unwrap()
    );

    let kind = fixture["kind"].as_str().unwrap();
    let schema_version = u32::try_from(fixture["schema_version"].as_u64().unwrap()).unwrap();
    let encoding = fixture["encoding"].as_str().unwrap();
    let payload = fixture["payload"].as_str().unwrap();
    let canonical = crypto::canonical_envelope(kind, schema_version, encoding, payload).unwrap();
    assert_eq!(
        sha256_bytes(canonical.as_bytes()),
        vector["canonical_envelope_sha256"].as_str().unwrap()
    );

    let integrity =
        crypto::compute_integrity(kind, schema_version, encoding, payload, key).unwrap();
    assert_eq!(integrity.alg, "hmac-sha256");
    assert_eq!(
        integrity.value,
        vector["integrity_value_hex"].as_str().unwrap()
    );
    crypto::verify_integrity(kind, schema_version, encoding, payload, key, &integrity).unwrap();

    let mut tampered_payload = payload.to_string();
    tampered_payload.replace_range(10..11, if &payload[10..11] == "A" { "B" } else { "A" });
    let error = crypto::verify_integrity(
        kind,
        schema_version,
        encoding,
        &tampered_payload,
        key,
        &integrity,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityMismatch);

    let bad_value = BackupIntegrity {
        alg: "hmac-sha256".to_string(),
        value: "0".repeat(64),
    };
    assert_eq!(
        crypto::verify_integrity(kind, schema_version, encoding, payload, key, &bad_value)
            .unwrap_err()
            .code,
        ErrorCode::IntegrityMismatch
    );
    let bad_alg = BackupIntegrity {
        alg: "md5".to_string(),
        value: integrity.value.clone(),
    };
    assert_eq!(
        crypto::verify_integrity(kind, schema_version, encoding, payload, key, &bad_alg)
            .unwrap_err()
            .code,
        ErrorCode::IntegrityMismatch
    );
}

#[test]
fn wrong_key_and_malformed_prefix_are_rejected() {
    let ciphertext = crypto::encrypt_bytes_with_salt(b"secret", "right-key", &[1_u8; 8]).unwrap();
    assert_eq!(
        crypto::decrypt_bytes(&ciphertext, "wrong-key")
            .unwrap_err()
            .code,
        ErrorCode::CredentialDenied
    );
    assert_eq!(
        crypto::decrypt_bytes(
            &crypto::encode_openssl_base64(b"not-a-salted-envelope"),
            "right-key"
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        crypto::decrypt_bytes("", "right-key").unwrap_err().code,
        ErrorCode::InvalidArgument
    );
}
