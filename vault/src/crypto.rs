//! AES-256-GCM encryption, SHA-256 hashing, base64 codecs, and `vault.amv`
//! envelope decoding matching `src-tauri/src/cloud_sync/crypto.rs` and
//! `envelope.rs` byte-for-byte.

use aes_gcm::aead::{Aead, AeadCore, Key, KeyInit, OsRng};
use aes_gcm::{Aes256Gcm, Nonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const ENVELOPE_MAGIC: &[u8; 8] = b"AMVAULT1";
const ENVELOPE_FORMAT: u32 = 1;
const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn vault_key(password: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(password.as_bytes());
    let out = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&out);
    key
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn vault_encrypt(key: &[u8; 32], plain: &[u8]) -> Result<Vec<u8>, String> {
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let sealed = cipher
        .encrypt(&nonce, plain)
        .map_err(|_| "encryption failed".to_string())?;
    let mut out = nonce.to_vec();
    out.extend_from_slice(&sealed);
    Ok(out)
}

pub fn vault_decrypt(key: &[u8; 32], blob: &[u8]) -> Result<Vec<u8>, String> {
    if blob.len() <= 12 {
        return Err("ciphertext truncated".into());
    }
    let (nonce, ciphertext) = blob.split_at(12);
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    cipher
        .decrypt(Nonce::from_slice(nonce), ciphertext)
        .map_err(|_| "decryption failed (check sync password)".to_string())
}

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    let mut buf: u32 = 0;
    let mut bits = 0u32;
    for byte in data {
        buf = (buf << 8) | *byte as u32;
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            out.push(B64_TABLE[((buf >> bits) & 0x3f) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(B64_TABLE[((buf << (6 - bits)) & 0x3f) as usize] as char);
    }
    out
}

/// URL-safe base64 without `=` padding (RFC 7636 PKCE S256).
pub fn b64url_encode(data: &[u8]) -> String {
    b64_encode(data)
        .replace('+', "-")
        .replace('/', "_")
}

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let out = hasher.finalize();
    let mut buf = [0u8; 32];
    buf.copy_from_slice(&out);
    buf
}

pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let trimmed: Vec<u8> = s
        .bytes()
        .filter(|b| !b.is_ascii_whitespace() && *b != b'=')
        .collect();
    if trimmed.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(trimmed.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits = 0u32;
    for byte in trimmed {
        let v = B64_TABLE.iter().position(|c| *c == byte)? as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvelopeObject {
    pub key: String,
    #[serde(default)]
    pub revision: i64,
    pub content_hash: String,
    pub payload: String,
    pub updated_at: String,
    #[serde(default)]
    pub device_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvelopeTombstone {
    pub key: String,
    #[serde(default)]
    pub revision: i64,
    pub deleted_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultEnvelope {
    pub format: u32,
    #[serde(default)]
    pub revision: i64,
    #[serde(default)]
    pub objects: Vec<EnvelopeObject>,
    #[serde(default)]
    pub tombstones: Vec<EnvelopeTombstone>,
}

impl Default for VaultEnvelope {
    fn default() -> Self {
        Self {
            format: ENVELOPE_FORMAT,
            revision: 0,
            objects: Vec::new(),
            tombstones: Vec::new(),
        }
    }
}

pub fn encode_envelope(key: &[u8; 32], envelope: &VaultEnvelope) -> Result<Vec<u8>, String> {
    let plain = serde_json::to_vec(envelope).map_err(|e| format!("envelope encode error: {e}"))?;
    let sealed = vault_encrypt(key, &plain)?;
    let mut out = ENVELOPE_MAGIC.to_vec();
    out.extend_from_slice(&sealed);
    Ok(out)
}

pub fn decode_envelope(key: &[u8; 32], bytes: &[u8]) -> Result<VaultEnvelope, String> {
    if bytes.len() <= ENVELOPE_MAGIC.len() || &bytes[..ENVELOPE_MAGIC.len()] != ENVELOPE_MAGIC {
        return Err("invalid AMVAULT1 envelope header".into());
    }
    let plain = vault_decrypt(key, &bytes[ENVELOPE_MAGIC.len()..])?;
    let envelope: VaultEnvelope =
        serde_json::from_slice(&plain).map_err(|e| format!("invalid envelope JSON: {e}"))?;
    if envelope.format != ENVELOPE_FORMAT {
        return Err(format!("unsupported envelope format: {}", envelope.format));
    }
    Ok(envelope)
}
