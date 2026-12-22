//! OpenSSL-compatible iCloud backup encryption and HMAC integrity.
//!
//! v0.60 backups use the OpenSSL `enc -aes-256-cbc -pbkdf2 -salt -base64`
//! envelope. The format is fixed for compatibility:
//!
//! - `Salted__` header followed by an 8-byte salt
//! - PBKDF2-HMAC-SHA-256, 10,000 iterations, 48 derived bytes (32-byte key + 16-byte IV)
//! - AES-256-CBC with PKCS#7 padding
//! - standard base64 wrapped at 64 columns with a trailing LF
//!
//! v1.0 adds a mandatory HMAC-SHA-256 over the canonical envelope fields
//! `kind,schema_version,encoding,payload`.

use aes::Aes256;
use base64::Engine;
use cbc::cipher::generic_array::GenericArray;
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use cbc::{Decryptor, Encryptor};
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::Serialize;
use sha2::Sha256;
use sms_contracts::{AppError, BackupIntegrity, ErrorCode};
use zeroize::Zeroizing;

pub const BACKUP_KIND: &str = "skill-mcp-studio-cloud-backup";
pub const BACKUP_SCHEMA_VERSION: u32 = 2;
pub const LEGACY_PLAINTEXT_SCHEMA: u32 = 1;
pub const ENCRYPTION_ALG: &str = "aes-256-cbc-pbkdf2";
pub const HMAC_ALG: &str = "hmac-sha256";
pub const OPENSSL_HEADER: &[u8] = b"Salted__";
pub const SALT_BYTES: usize = 8;
pub const PBKDF2_ITERATIONS: u32 = 10_000;
pub const ENC_KEY_BYTES: usize = 32;
pub const IV_BYTES: usize = 16;
pub const DERIVED_KEY_BYTES: usize = ENC_KEY_BYTES + IV_BYTES;
pub const BASE64_LINE_WIDTH: usize = 64;
pub const MAC_KEY_DOMAIN: &[u8] = b"skill-mcp-studio:icloud-backup:hmac-key:v1";
pub const INTEGRITY_PREFIX: &[u8] = b"skill-mcp-studio:icloud-backup:hmac:v1\n";

type Aes256CbcEnc = Encryptor<Aes256>;
type Aes256CbcDec = Decryptor<Aes256>;

#[derive(Debug, Serialize)]
struct CanonicalEnvelope<'a> {
    kind: &'a str,
    schema_version: u32,
    encoding: &'a str,
    payload: &'a str,
}

fn derive_material(passphrase: &[u8], salt: &[u8]) -> Result<Zeroizing<Vec<u8>>, AppError> {
    if salt.len() != SALT_BYTES {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("backup salt must be {SALT_BYTES} bytes"),
        ));
    }
    let mut derived = Zeroizing::new(vec![0_u8; DERIVED_KEY_BYTES]);
    pbkdf2_hmac::<Sha256>(passphrase, salt, PBKDF2_ITERATIONS, &mut derived);
    Ok(derived)
}

pub fn derive_mac_key(passphrase: &str, salt: &[u8; SALT_BYTES]) -> Result<[u8; 32], AppError> {
    let derived = derive_material(passphrase.as_bytes(), salt)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&derived[..ENC_KEY_BYTES]).map_err(|_| {
        AppError::new(
            ErrorCode::ExecutionError,
            "cannot initialize backup HMAC key",
        )
    })?;
    mac.update(MAC_KEY_DOMAIN);
    let bytes = mac.finalize().into_bytes();
    let mut out = [0_u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}

pub fn derive_key_material(
    passphrase: &str,
    salt: &[u8; SALT_BYTES],
) -> Result<([u8; 32], [u8; 16]), AppError> {
    let derived = derive_material(passphrase.as_bytes(), salt)?;
    let mut key = [0_u8; ENC_KEY_BYTES];
    let mut iv = [0_u8; IV_BYTES];
    key.copy_from_slice(&derived[..ENC_KEY_BYTES]);
    iv.copy_from_slice(&derived[ENC_KEY_BYTES..]);
    Ok((key, iv))
}

fn pkcs7_pad(plaintext: &[u8]) -> Vec<u8> {
    let padding = 16 - (plaintext.len() % 16);
    let mut padded = Vec::with_capacity(plaintext.len() + padding);
    padded.extend_from_slice(plaintext);
    padded.extend(std::iter::repeat_n(padding as u8, padding));
    padded
}

fn pkcs7_unpad(mut padded: Vec<u8>) -> Result<Vec<u8>, AppError> {
    let Some(&last) = padded.last() else {
        return Err(AppError::new(
            ErrorCode::CredentialDenied,
            "backup decrypt failed: empty plaintext",
        ));
    };
    let padding = usize::from(last);
    if padding == 0 || padding > 16 || padding > padded.len() {
        return Err(AppError::new(
            ErrorCode::CredentialDenied,
            "backup decrypt failed: invalid PKCS#7 padding (wrong key or corrupted payload)",
        ));
    }
    if padded[padded.len() - padding..]
        .iter()
        .any(|byte| *byte != padding as u8)
    {
        return Err(AppError::new(
            ErrorCode::CredentialDenied,
            "backup decrypt failed: invalid PKCS#7 padding (wrong key or corrupted payload)",
        ));
    }
    padded.truncate(padded.len() - padding);
    Ok(padded)
}

pub fn encode_openssl_base64(bytes: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut rendered = String::with_capacity(encoded.len() + encoded.len() / BASE64_LINE_WIDTH + 2);
    for chunk in encoded.as_bytes().chunks(BASE64_LINE_WIDTH) {
        rendered.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        rendered.push('\n');
    }
    rendered
}

fn decode_openssl_base64(text: &str) -> Result<Vec<u8>, AppError> {
    let compact: String = text
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .collect();
    if compact.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "backup payload is empty",
        ));
    }
    base64::engine::general_purpose::STANDARD
        .decode(compact)
        .map_err(|error| {
            AppError::new(
                ErrorCode::InvalidArgument,
                format!("backup payload is not valid base64: {error}"),
            )
        })
}

pub fn encrypt_bytes_with_salt(
    plaintext: &[u8],
    passphrase: &str,
    salt: &[u8; SALT_BYTES],
) -> Result<String, AppError> {
    let derived = derive_material(passphrase.as_bytes(), salt)?;
    let key = GenericArray::clone_from_slice(&derived[..ENC_KEY_BYTES]);
    let iv = GenericArray::clone_from_slice(&derived[ENC_KEY_BYTES..]);
    let mut encryptor = Aes256CbcEnc::new(&key, &iv);
    let mut buffer = pkcs7_pad(plaintext);
    for block in buffer.as_chunks_mut::<16>().0 {
        encryptor.encrypt_block_mut(GenericArray::from_mut_slice(block));
    }
    let mut raw = Vec::with_capacity(OPENSSL_HEADER.len() + SALT_BYTES + buffer.len());
    raw.extend_from_slice(OPENSSL_HEADER);
    raw.extend_from_slice(salt);
    raw.extend_from_slice(&buffer);
    Ok(encode_openssl_base64(&raw))
}

pub fn encrypt_bytes(plaintext: &[u8], passphrase: &str) -> Result<String, AppError> {
    let mut salt = [0_u8; SALT_BYTES];
    OsRng.fill_bytes(&mut salt);
    encrypt_bytes_with_salt(plaintext, passphrase, &salt)
}

pub fn decrypt_bytes(ciphertext_base64: &str, passphrase: &str) -> Result<Vec<u8>, AppError> {
    let raw = decode_openssl_base64(ciphertext_base64)?;
    if raw.len() < OPENSSL_HEADER.len() + SALT_BYTES + 16 {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "backup payload is too short",
        ));
    }
    if &raw[..OPENSSL_HEADER.len()] != OPENSSL_HEADER {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "backup payload does not start with Salted__",
        ));
    }
    let salt = &raw[OPENSSL_HEADER.len()..OPENSSL_HEADER.len() + SALT_BYTES];
    let ciphertext = &raw[OPENSSL_HEADER.len() + SALT_BYTES..];
    if ciphertext.len() % 16 != 0 {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "backup ciphertext is not block aligned",
        ));
    }
    let derived = derive_material(passphrase.as_bytes(), salt)?;
    let key = GenericArray::clone_from_slice(&derived[..ENC_KEY_BYTES]);
    let iv = GenericArray::clone_from_slice(&derived[ENC_KEY_BYTES..]);
    let mut decryptor = Aes256CbcDec::new(&key, &iv);
    let mut buffer = ciphertext.to_vec();
    for block in buffer.as_chunks_mut::<16>().0 {
        decryptor.decrypt_block_mut(GenericArray::from_mut_slice(block));
    }
    pkcs7_unpad(buffer)
}

pub fn extract_salt(payload: &str) -> Result<[u8; SALT_BYTES], AppError> {
    let raw = decode_openssl_base64(payload)?;
    if raw.len() < OPENSSL_HEADER.len() + SALT_BYTES
        || &raw[..OPENSSL_HEADER.len()] != OPENSSL_HEADER
    {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "backup payload does not contain a Salted__ header",
        ));
    }
    let mut salt = [0_u8; SALT_BYTES];
    salt.copy_from_slice(&raw[OPENSSL_HEADER.len()..OPENSSL_HEADER.len() + SALT_BYTES]);
    Ok(salt)
}

pub fn canonical_envelope(
    kind: &str,
    schema_version: u32,
    encoding: &str,
    payload: &str,
) -> Result<String, AppError> {
    serde_json::to_string(&CanonicalEnvelope {
        kind,
        schema_version,
        encoding,
        payload,
    })
    .map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot canonicalize backup envelope: {error}"),
        )
    })
}

fn compute_hmac_value(
    passphrase: &str,
    salt: &[u8; SALT_BYTES],
    canonical: &str,
) -> Result<String, AppError> {
    let mac_key = derive_mac_key(passphrase, salt)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&mac_key)
        .map_err(|_| AppError::new(ErrorCode::ExecutionError, "cannot initialize backup HMAC"))?;
    mac.update(INTEGRITY_PREFIX);
    mac.update(canonical.as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

pub fn compute_integrity(
    kind: &str,
    schema_version: u32,
    encoding: &str,
    payload: &str,
    passphrase: &str,
) -> Result<BackupIntegrity, AppError> {
    let canonical = canonical_envelope(kind, schema_version, encoding, payload)?;
    let salt = extract_salt(payload)?;
    let value = compute_hmac_value(passphrase, &salt, &canonical)?;
    Ok(BackupIntegrity {
        alg: HMAC_ALG.to_string(),
        value,
    })
}

pub fn verify_integrity(
    kind: &str,
    schema_version: u32,
    encoding: &str,
    payload: &str,
    passphrase: &str,
    integrity: &BackupIntegrity,
) -> Result<(), AppError> {
    if integrity.alg != HMAC_ALG {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            format!("unsupported backup integrity algorithm: {}", integrity.alg),
        ));
    }
    if integrity.value.len() != 64
        || !integrity
            .value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "backup integrity value must be 64 lowercase hex characters",
        ));
    }
    let expected =
        compute_integrity(kind, schema_version, encoding, payload, passphrase).map_err(|_| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                "backup integrity check failed (malformed or tampered payload)",
            )
        })?;
    let expected_bytes = hex::decode(&expected.value).map_err(|_| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            "computed backup integrity is invalid",
        )
    })?;
    let actual_bytes = hex::decode(&integrity.value).map_err(|_| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            "backup integrity value is not valid hex",
        )
    })?;
    if constant_time_eq(&expected_bytes, &actual_bytes) {
        Ok(())
    } else {
        Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "backup integrity check failed",
        ))
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (a, b) in left.iter().zip(right) {
        difference |= a ^ b;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_wraps_at_64_columns_and_ends_with_lf() {
        let bytes: Vec<u8> = (0..100).collect();
        let encoded = encode_openssl_base64(&bytes);
        assert!(encoded.ends_with('\n'));
        assert!(encoded
            .trim_end_matches('\n')
            .split('\n')
            .all(|line| line.len() <= BASE64_LINE_WIDTH));
        let decoded = decode_openssl_base64(&encoded).unwrap();
        assert_eq!(decoded, bytes);
    }

    #[test]
    fn roundtrip_with_fixed_salt() {
        let salt = [7_u8; SALT_BYTES];
        let ciphertext = encrypt_bytes_with_salt(b"hello", "synthetic-key", &salt).unwrap();
        assert_eq!(extract_salt(&ciphertext).unwrap(), salt);
        assert_eq!(
            decrypt_bytes(&ciphertext, "synthetic-key").unwrap(),
            b"hello"
        );
        assert_eq!(
            decrypt_bytes(&ciphertext, "wrong-key").unwrap_err().code,
            ErrorCode::CredentialDenied
        );
    }

    #[test]
    fn canonical_envelope_matches_compact_field_order() {
        let text = canonical_envelope("kind", 2, "enc", "payload").unwrap();
        assert_eq!(
            text,
            r#"{"kind":"kind","schema_version":2,"encoding":"enc","payload":"payload"}"#
        );
    }
}
