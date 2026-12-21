//! Auto-update manifest validation shared by the agent (and unit-tested
//! on any platform). The manifest arrives inside the authenticated
//! heartbeat response (deviceToken) as
//! `{version, expiresAt, files:[{name,url,sha256,size}], signature}` and
//! is Ed25519-verified against the compile-in UPDATE_PUBKEY_HEX (private
//! key held offline by the coordinator) before anything is downloaded.
//! Files are then fetched over HTTPS from remote.serverlab.cv only (no
//! redirects), size- and SHA-256-checked, and only a strictly newer
//! *signed* version is ever applied (anti-downgrade on signed data).

use sha2::{Digest, Sha256};
use std::cmp::Ordering;

/// Files the updater may ever replace. Anything else in a manifest is
/// rejected wholesale (no partial apply of a suspicious manifest).
pub const UPDATABLE_FILES: [&str; 2] = ["remote-agent.exe", "remote-input-agent.exe"];

pub const UPDATE_HOST: &str = "remote.serverlab.cv";

/// Parse "1.3.0" / "v1.3.0" / "1.3.0.0" into comparable components.
/// Rejects empty, non-numeric, negative or over-long versions.
pub fn parse_version(s: &str) -> Option<Vec<u64>> {
    let s = s.trim().strip_prefix('v').unwrap_or(s.trim());
    if s.is_empty() || s.len() > 32 {
        return None;
    }
    let parts: Vec<&str> = s.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut out = Vec::with_capacity(parts.len());
    for p in parts {
        if p.is_empty() || p.len() > 6 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        out.push(p.parse::<u64>().ok()?);
    }
    Some(out)
}

pub fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    let (a, b) = (parse_version(a)?, parse_version(b)?);
    for i in 0..a.len().max(b.len()) {
        let ord = a.get(i).copied().unwrap_or(0).cmp(&b.get(i).copied().unwrap_or(0));
        if ord != Ordering::Equal {
            return Some(ord);
        }
    }
    Some(Ordering::Equal)
}

/// Only strictly-newer versions are applied: equal = already current,
/// older = downgrade attempt / stale manifest, both rejected.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    compare_versions(candidate, current) == Some(Ordering::Greater)
}

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn verify_sha256(data: &[u8], expected_hex: &str) -> bool {
    let expected = expected_hex.trim().to_ascii_lowercase();
    expected.len() == 64
        && expected.bytes().all(|b| b.is_ascii_hexdigit())
        && sha256_hex(data) == expected
}

/// A manifest file entry is acceptable only if the name is whitelisted and
/// the URL is https on exactly UPDATE_HOST (no userinfo, no odd port, no
/// look-alike suffix host).
pub fn validate_update_file(name: &str, url: &str) -> bool {
    if !UPDATABLE_FILES.contains(&name) {
        return false;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let (authority, _path) = match rest.split_once('/') {
        Some((a, p)) => (a, p),
        None => (rest, ""),
    };
    if authority.contains('@') {
        return false;
    }
    let host = match authority.split_once(':') {
        Some((h, port)) => {
            if port != "443" {
                return false;
            }
            h
        }
        None => authority,
    };
    host.eq_ignore_ascii_case(UPDATE_HOST)
}


/// Ed25519 public key for update manifests (coordinator-generated,
/// private key offline). Rotating it requires shipping a new installer.
pub const UPDATE_PUBKEY_HEX: &str =
    "8b9b6dcb9c49106181849e8ebba6203938c3b43956272461795c3842dc8da185";

/// One signed manifest file entry: (name, sha256 hex, size bytes).
pub type ManifestFile<'a> = (&'a str, &'a str, u64);

/// Canonical signed bytes, fixed format (coordinator/backend must match
/// byte-for-byte):
/// `remote-update-v1\n{version}\n{expiresAt}\n` then one
/// `{name} {sha256} {size}\n` per file, sorted by name. sha256 lowercase.
pub fn canonical_manifest_bytes(
    version: &str,
    expires_at: u64,
    files: &[ManifestFile<'_>],
) -> Vec<u8> {
    let mut sorted: Vec<ManifestFile<'_>> = files.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    let mut out = format!("remote-update-v1\n{version}\n{expires_at}\n");
    for (name, sha256, size) in sorted {
        out.push_str(&format!("{} {} {}\n", name, sha256.to_ascii_lowercase(), size));
    }
    out.into_bytes()
}

fn hex_bytes(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// Minimal standard-base64 decoder (signature transport encoding).
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().filter(|&&c| c == b'=').count();
        if pad > 2 {
            return None;
        }
        let mut acc: u32 = 0;
        for (i, &c) in chunk.iter().enumerate() {
            if c == b'=' {
                if i < 2 {
                    return None;
                }
            } else {
                acc |= val(c)? << (18 - 6 * i);
            }
        }
        out.push((acc >> 16) as u8);
        if pad < 2 {
            out.push((acc >> 8) as u8);
        }
        if pad < 1 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

pub fn verify_manifest_signature_with_key(
    version: &str,
    expires_at: u64,
    files: &[ManifestFile<'_>],
    signature_b64: &str,
    pubkey_hex: &str,
) -> bool {
    use ed25519_dalek::{Signature, VerifyingKey};
    let Some(pk) = hex_bytes(pubkey_hex).filter(|v| v.len() == 32) else {
        return false;
    };
    let mut pk_arr = [0u8; 32];
    pk_arr.copy_from_slice(&pk);
    let Ok(key) = VerifyingKey::from_bytes(&pk_arr) else {
        return false;
    };
    let Some(sig) = base64_decode(signature_b64).filter(|v| v.len() == 64) else {
        return false;
    };
    let mut sig_arr = [0u8; 64];
    sig_arr.copy_from_slice(&sig);
    let signature = Signature::from_bytes(&sig_arr);
    key.verify_strict(
        &canonical_manifest_bytes(version, expires_at, files),
        &signature,
    )
    .is_ok()
}

/// Verify against the compile-in production key.
pub fn verify_manifest_signature(
    version: &str,
    expires_at: u64,
    files: &[ManifestFile<'_>],
    signature_b64: &str,
) -> bool {
    verify_manifest_signature_with_key(
        version,
        expires_at,
        files,
        signature_b64,
        UPDATE_PUBKEY_HEX,
    )
}

/// Expired manifests are rejected even if correctly signed (replay of an
/// old, still-newer-than-current manifest must not live forever).
pub fn manifest_expired(expires_at: u64, now: u64) -> bool {
    expires_at == 0 || now > expires_at
}

/// Heartbeat piggyback throttle: check at most once per `interval_secs`.
/// A last-check timestamp in the future (clock moved backwards) counts as
/// due only if it is implausibly far ahead, so a small skew cannot wedge
/// updates forever.
pub fn update_due(last_check: u64, now: u64, interval_secs: u64) -> bool {
    if last_check == 0 {
        return true;
    }
    if last_check > now {
        return last_check - now > interval_secs;
    }
    now - last_check >= interval_secs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare_and_downgrade_reject() {
        assert!(is_newer("1.3.0", "1.2.2"));
        assert!(is_newer("v1.3.1", "1.3.0"));
        assert!(is_newer("1.3.0.1", "1.3.0"));
        assert!(is_newer("2.0.0", "1.9.9"));
        assert!(!is_newer("1.3.0", "1.3.0"), "equal must not apply");
        assert!(!is_newer("1.2.2", "1.3.0"), "downgrade must not apply");
        assert!(!is_newer("1.3.0", "1.3.0.0"));
        assert!(!is_newer("garbage", "1.3.0"));
        assert!(!is_newer("", "1.3.0"));
        assert!(!is_newer("1.-1.0", "1.3.0"));
        assert!(!is_newer("1.3.0.0.1", "1.3.0"));
        assert_eq!(compare_versions("1.10.0", "1.9.0"), Some(Ordering::Greater));
    }

    #[test]
    fn sha256_verify() {
        // Known vector: sha256("abc").
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256_hex(b"abc"), abc);
        assert!(verify_sha256(b"abc", abc));
        assert!(verify_sha256(b"abc", &abc.to_ascii_uppercase()));
        assert!(!verify_sha256(b"abd", abc));
        assert!(!verify_sha256(b"abc", "ba7816"));
        assert!(!verify_sha256(b"abc", ""));
    }

    #[test]
    fn manifest_file_validation() {
        assert!(validate_update_file(
            "remote-agent.exe",
            "https://remote.serverlab.cv/agent/1.3.0/remote-agent.exe"
        ));
        assert!(validate_update_file(
            "remote-input-agent.exe",
            "https://remote.serverlab.cv:443/x.exe"
        ));
        // Wrong host / look-alike / scheme / userinfo / port / name.
        assert!(!validate_update_file("remote-agent.exe", "https://evil.example/x"));
        assert!(!validate_update_file(
            "remote-agent.exe",
            "https://remote.serverlab.cv.evil.example/x"
        ));
        assert!(!validate_update_file(
            "remote-agent.exe",
            "http://remote.serverlab.cv/x"
        ));
        assert!(!validate_update_file(
            "remote-agent.exe",
            "https://user@remote.serverlab.cv/x"
        ));
        assert!(!validate_update_file(
            "remote-agent.exe",
            "https://remote.serverlab.cv:8443/x"
        ));
        assert!(!validate_update_file(
            "rustdesk.exe",
            "https://remote.serverlab.cv/x"
        ));
        assert!(!validate_update_file(
            "../remote-agent.exe",
            "https://remote.serverlab.cv/x"
        ));
    }

    #[test]
    fn throttle() {
        let h = 6 * 3600;
        assert!(update_due(0, 1_000_000, h));
        assert!(!update_due(1_000_000, 1_000_000 + h - 1, h));
        assert!(update_due(1_000_000, 1_000_000 + h, h));
        assert!(!update_due(1_000_100, 1_000_000, h), "small skew: not due");
        assert!(update_due(1_000_000 + h + 1, 1_000_000, h), "huge skew: due");
    }

    #[test]
    fn ed25519_manifest_signature() {
        use ed25519_dalek::{Signer, SigningKey};
        // Throwaway deterministic test keypair (never the production key).
        let signing = SigningKey::from_bytes(&[7u8; 32]);
        let pubkey_hex: String = signing
            .verifying_key()
            .to_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let files: Vec<ManifestFile<'_>> = vec![
            ("remote-input-agent.exe", "aa11", 12345),
            ("remote-agent.exe", "bb22", 6789),
        ];
        // Canonical form: header + files sorted by name.
        assert_eq!(
            String::from_utf8(canonical_manifest_bytes("1.3.0", 1893456000, &files)).unwrap(),
            "remote-update-v1\n1.3.0\n1893456000\nremote-agent.exe bb22 6789\nremote-input-agent.exe aa11 12345\n"
        );
        let sig = signing.sign(&canonical_manifest_bytes("1.3.0", 1893456000, &files));
        // base64-encode by hand via the decoder's inverse check below.
        let sig_b64 = base64_encode_for_test(&sig.to_bytes());
        assert!(verify_manifest_signature_with_key(
            "1.3.0", 1893456000, &files, &sig_b64, &pubkey_hex
        ));
        // Tampered version / expiry / size / sha all fail.
        assert!(!verify_manifest_signature_with_key(
            "1.3.1", 1893456000, &files, &sig_b64, &pubkey_hex
        ));
        assert!(!verify_manifest_signature_with_key(
            "1.3.0", 1893456001, &files, &sig_b64, &pubkey_hex
        ));
        let tampered: Vec<ManifestFile<'_>> = vec![
            ("remote-input-agent.exe", "aa11", 12346),
            ("remote-agent.exe", "bb22", 6789),
        ];
        assert!(!verify_manifest_signature_with_key(
            "1.3.0", 1893456000, &tampered, &sig_b64, &pubkey_hex
        ));
        // Production key must not verify a test-key signature.
        assert!(!verify_manifest_signature("1.3.0", 1893456000, &files, &sig_b64));
        assert!(!verify_manifest_signature_with_key(
            "1.3.0", 1893456000, &files, "not-base64!!", &pubkey_hex
        ));
        assert!(manifest_expired(100, 101));
        assert!(!manifest_expired(100, 100));
        assert!(manifest_expired(0, 0));
    }

    fn base64_encode_for_test(data: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
            let acc = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
            out.push(ALPHABET[(acc >> 18) as usize & 63] as char);
            out.push(ALPHABET[(acc >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 { ALPHABET[(acc >> 6) as usize & 63] as char } else { '=' });
            out.push(if chunk.len() > 2 { ALPHABET[acc as usize & 63] as char } else { '=' });
        }
        // Round-trip through the production decoder.
        assert_eq!(base64_decode(&out).as_deref(), Some(data));
        out
    }
}
