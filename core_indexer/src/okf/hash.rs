//! BLAKE3 domain-separated hashes for the OKFgraph migration contract.
//!
//! Phase 1 pins the helpers and their vectors; the production embedding
//! pipeline switch to these keys happens in Phase 3. Never mix `xxh3`/SHA-256
//! values with these digests: JSON/API always carries 32 bytes as lowercase
//! 64-character hex.

use blake3::Hasher;

pub const FILE_DOMAIN: &str = "coderadar.file.v1";
pub const EMBED_BODY_DOMAIN: &str = "coderadar.embed_body.v1";
pub const CACHE_CONFIG_DOMAIN: &str = "coderadar.cache.v1";
pub const EDIT_EVENT_DOMAIN: &str = "okfgraph.edit_event.v1";

/// `BLAKE3(derive_key(domain), bytes)` as 32 raw bytes.
pub fn derive_32(domain: &str, bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Hasher::new_derive_key(domain);
    hasher.update(bytes);
    *hasher.finalize().as_bytes()
}

/// Lowercase 64-character hex for a digest.
pub fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Parse exactly 64 lowercase hex characters into 32 bytes.
pub fn parse_hex_32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let bytes = text.as_bytes();
    for (index, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let hi = lower_hex_nibble(pair[0])?;
        let lo = lower_hex_nibble(pair[1])?;
        out[index] = (hi << 4) | lo;
    }
    Some(out)
}

fn lower_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// File-state hash for `pre_hash`/`post_hash` and non-Git cache keys.
pub fn file_hash_bytes(bytes: &[u8]) -> [u8; 32] {
    derive_32(FILE_DOMAIN, bytes)
}

pub fn file_hash_hex(bytes: &[u8]) -> String {
    hex_lower(&file_hash_bytes(bytes))
}

/// Embedding body dedup digest (`coderadar.embed_body.v1`).
pub fn embed_body_hash_bytes(bytes: &[u8]) -> [u8; 32] {
    derive_32(EMBED_BODY_DOMAIN, bytes)
}

/// Embedding body dedup digest (`coderadar.embed_body.v1`).
pub fn embed_body_hash_hex(text: &str) -> String {
    hex_lower(&embed_body_hash_bytes(text.as_bytes()))
}

/// Disposable cache header/config fingerprint (`coderadar.cache.v1`).
pub fn cache_config_hash_hex(canonical_bytes: &[u8]) -> String {
    hex_lower(&derive_32(CACHE_CONFIG_DOMAIN, canonical_bytes))
}

/// `{model}#pp{preprocess_version}#{blake3_hex}` dedup key.
pub fn embed_dedup_key(model: &str, preprocess_version: u32, digest_hex: &str) -> String {
    format!("{model}#pp{preprocess_version}#{digest_hex}")
}

/// Whether `text` is exactly 64 lowercase hex characters.
pub fn is_digest_hex(text: &str) -> bool {
    parse_hex_32(text).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../../tests/fixtures/okf/embeddings/hash_contract.json"
        ))
        .expect("hash contract fixture")
    }

    #[test]
    fn embedding_hash_fixtures_match_contract() {
        let fixture = fixture();
        let cases = fixture["embedding_hash_cases"].as_array().unwrap();
        let model = fixture["coderadar_config"]["model"].as_str().unwrap();
        let version = fixture["coderadar_config"]["preprocess_version"]
            .as_u64()
            .unwrap() as u32;
        assert_eq!(model, "google/embeddinggemma-2");
        assert_eq!(version, 2);
        for case in cases {
            let text = case["embed_text"].as_str().unwrap();
            let want = case["blake3_hex"].as_str().unwrap();
            let got = embed_body_hash_hex(text);
            assert_eq!(got, want, "{}", case["name"]);
            assert_eq!(
                embed_dedup_key(model, version, &got),
                case["dedup_key"].as_str().unwrap(),
                "{}",
                case["name"]
            );
            assert_eq!(got.len(), 64);
            assert!(is_digest_hex(&got));
            assert!(!is_digest_hex(&got.to_uppercase()));
        }
    }

    #[test]
    fn file_hash_fixtures_match_contract() {
        let fixture = fixture();
        for case in fixture["file_hash_cases"].as_array().unwrap() {
            let bytes = match case.get("input_hex").and_then(|v| v.as_str()) {
                Some(hex) => {
                    let mut out = Vec::new();
                    for pair in hex.as_bytes().as_chunks::<2>().0 {
                        let text = std::str::from_utf8(pair).unwrap();
                        out.push(u8::from_str_radix(text, 16).unwrap());
                    }
                    out
                }
                None => case["input_utf8"].as_str().unwrap().as_bytes().to_vec(),
            };
            assert_eq!(
                file_hash_hex(&bytes),
                case["blake3_hex"].as_str().unwrap(),
                "{}",
                case["name"]
            );
        }
    }

    #[test]
    fn cache_config_fixtures_match_contract() {
        let fixture = fixture();
        for case in fixture["config_fingerprint_cases"].as_array().unwrap() {
            let bytes = case["canonical_bytes_utf8"].as_str().unwrap().as_bytes();
            assert_eq!(
                cache_config_hash_hex(bytes),
                case["blake3_hex"].as_str().unwrap(),
                "{}",
                case["name"]
            );
        }
    }

    #[test]
    fn parse_hex_is_strict() {
        let hex = "0123456789abcdef".repeat(4);
        assert!(parse_hex_32(&hex).is_some());
        assert!(parse_hex_32(&hex.to_uppercase()).is_none());
        assert!(parse_hex_32(&hex[..62]).is_none());
        assert!(parse_hex_32(&format!("{hex}0")).is_none());
        assert!(parse_hex_32("g123456789abcdef").is_none());
    }
}
