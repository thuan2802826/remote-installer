#[cfg(windows)]
pub mod winapi;
pub mod proc;
pub mod repair;
pub mod update;

use getrandom::getrandom;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fmt,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    time::Duration,
};

const MAGIC: &[u8; 8] = b"RMTTRL01";
const FOOTER_LEN: u64 = 18;
const MAX_PAYLOAD: usize = 8192;
const ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trailer {
    pub token: String,
    pub username: String,
    #[serde(rename = "expiresAt")]
    pub expires_at: i64,
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

pub fn read_trailer(path: &Path) -> Option<Trailer> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len < FOOTER_LEN {
        return None;
    }

    file.seek(SeekFrom::End(-(FOOTER_LEN as i64))).ok()?;
    let mut footer = [0u8; FOOTER_LEN as usize];
    file.read_exact(&mut footer).ok()?;

    if &footer[..8] != MAGIC || u16::from_le_bytes([footer[8], footer[9]]) != 1 {
        return None;
    }

    let payload_len =
        u32::from_le_bytes([footer[10], footer[11], footer[12], footer[13]]) as usize;
    if payload_len == 0 || payload_len > MAX_PAYLOAD || len < FOOTER_LEN + payload_len as u64 {
        return None;
    }

    file.seek(SeekFrom::Start(len - FOOTER_LEN - payload_len as u64))
        .ok()?;
    let mut payload = vec![0u8; payload_len];
    file.read_exact(&mut payload).ok()?;

    let expected_crc = u32::from_le_bytes([footer[14], footer[15], footer[16], footer[17]]);
    if crc32(&payload) != expected_crc {
        return None;
    }

    let trailer: Trailer = serde_json::from_slice(&payload).ok()?;
    if trailer.token.is_empty() || trailer.username.is_empty() {
        return None;
    }
    Some(trailer)
}

pub fn append_trailer(input: &Path, output: &Path, trailer: &Trailer) -> io::Result<()> {
    let payload = serde_json::to_vec(trailer)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if payload.is_empty() || payload.len() > MAX_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "payload size out of range",
        ));
    }

    let mut source = File::open(input)?;
    let source_len = source.metadata()?.len();
    let copy_len = if read_trailer(input).is_some() {
        let mut footer = [0u8; FOOTER_LEN as usize];
        source.seek(SeekFrom::End(-(FOOTER_LEN as i64)))?;
        source.read_exact(&mut footer)?;
        let old_len =
            u32::from_le_bytes([footer[10], footer[11], footer[12], footer[13]]) as u64;
        source_len - FOOTER_LEN - old_len
    } else {
        source_len
    };

    source.seek(SeekFrom::Start(0))?;
    let mut dest = File::create(output)?;
    let mut remaining = copy_len;
    let mut buffer = [0u8; 64 * 1024];
    while remaining > 0 {
        let want = remaining.min(buffer.len() as u64) as usize;
        let count = source.read(&mut buffer[..want])?;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "input truncated",
            ));
        }
        dest.write_all(&buffer[..count])?;
        remaining -= count as u64;
    }

    let mut footer = [0u8; FOOTER_LEN as usize];
    footer[..8].copy_from_slice(MAGIC);
    footer[8..10].copy_from_slice(&1u16.to_le_bytes());
    footer[10..14].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    footer[14..18].copy_from_slice(&crc32(&payload).to_le_bytes());
    dest.write_all(&payload)?;
    dest.write_all(&footer)?;
    dest.flush()
}

pub const CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
pub const CODE_LEN: usize = 26; // 130 bits

/// Normalize a filename/manual enrollment code: grouping, case and the
/// look-alike letters O/I/L are forgiven. Returns the canonical 26 chars.
pub fn normalize_code(input: &str) -> Option<String> {
    let mut out = String::with_capacity(CODE_LEN);
    for c in input.trim().chars() {
        if c == '-' || c == ' ' || c == '_' { continue; }
        let c = match c.to_ascii_uppercase() { 'O' => '0', 'I' | 'L' => '1', x => x };
        if !CODE_ALPHABET.contains(&(c as u8)) { return None; }
        out.push(c);
    }
    if out.len() == CODE_LEN { Some(out) } else { None }
}

pub fn group_code(code: &str) -> String {
    code.as_bytes().chunks(5)
        .map(|x| std::str::from_utf8(x).unwrap_or(""))
        .collect::<Vec<_>>().join("-")
}

/// Extract the one-time code from `Remote-Setup-<code>.exe`, tolerating the
/// suffixes browsers/messengers add: ` (1)`, ` - Copy`, `(2)`, etc.
pub fn code_from_filename(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let rest = stem.strip_prefix("Remote-Setup-")
        .or_else(|| stem.strip_prefix("remote-setup-"))?;
    // Take the leading run of code/group characters; anything after a space
    // or parenthesis is a browser/messenger suffix, not part of the code.
    let head: String = rest.chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    normalize_code(&head)
}

pub fn gen_password() -> String {
    let mut bytes = [0u8; 32];
    getrandom(&mut bytes).expect("secure random generation failed");
    bytes
        .iter()
        .map(|b| ALPHABET[(*b & 63) as usize] as char)
        .collect()
}

#[derive(Debug)]
pub enum ApiError {
    Status(u16),
    Network,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status(code) => write!(f, "HTTP status {}", code),
            Self::Network => f.write_str("network error"),
        }
    }
}

impl std::error::Error for ApiError {}

pub fn post_json(url: &str, body: Value) -> Result<Value, ApiError> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .build();

    match agent.post(url).send_json(body) {
        Ok(response) => response.into_json().map_err(|_| ApiError::Network),
        Err(ureq::Error::Status(code, _)) => Err(ApiError::Status(code)),
        Err(ureq::Error::Transport(_)) => Err(ApiError::Network),
    }
}

/// Redact secrets from a setup log before it leaves the machine (and the
/// backend re-runs the same rules server-side). Covers grouped/plain
/// one-time installer codes, key=value / JSON secrets, bearer/cookie
/// headers and standalone 9-digit RustDesk IDs. Deliberately over-eager:
/// a redacted diagnostic number is cheaper than a leaked credential.
pub fn redact_log(text: &str) -> String {
    const KEYS: [&str; 12] = [
        "password", "passwd", "token", "secret", "credential",
        "authorization", "cookie", "rustdeskid", "rustdesk_id",
        "device_token", "input_token", "enrolltoken",
    ];
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        let mut redacted_line: Option<String> = None;
        for key in KEYS {
            if let Some(pos) = lower.find(key) {
                let after = &line[pos + key.len()..];
                if let Some(sep) = after.find(|c| c == '=' || c == ':') {
                    if sep <= 3 {
                        redacted_line = Some(format!(
                            "{}[redacted]",
                            &line[..pos + key.len() + sep + 1]
                        ));
                        break;
                    }
                }
            }
        }
        let line = redacted_line.as_deref().unwrap_or(line);
        // Token scan: grouped code, plain 26-char code, 9-digit ID.
        let bytes: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < bytes.len() {
            let c = bytes[i];
            if c.is_ascii_alphanumeric() {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == '-')
                {
                    i += 1;
                }
                let tok: String = bytes[start..i].iter().collect();
                let alnum: String = tok.chars().filter(|c| *c != '-').collect();
                let grouped_code = tok.len() == 31
                    && tok.matches('-').count() == 5
                    && alnum.len() == 26
                    && alnum.chars().all(|c| c.is_ascii_alphanumeric());
                let plain_code = tok.len() == 26
                    && tok.chars().any(|c| c.is_ascii_digit())
                    && tok.chars().any(|c| c.is_ascii_alphabetic());
                let rustdesk_id = tok.len() == 9
                    && tok.chars().all(|c| c.is_ascii_digit());
                if grouped_code || plain_code || rustdesk_id {
                    out.push_str("[redacted]");
                } else {
                    out.push_str(&tok);
                }
            } else {
                out.push(c);
                i += 1;
            }
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod code_tests {
    use super::*;
    use std::path::PathBuf;
    #[test]
    fn filename_code_plain() {
        let p = PathBuf::from("Remote-Setup-8K2P9-4QX7M-3ND6R-9T5W1-7BCD2-E.exe");
        assert_eq!(code_from_filename(&p).as_deref(), Some("8K2P94QX7M3ND6R9T5W17BCD2E"));
    }
    #[test]
    fn filename_code_browser_suffix() {
        for name in ["Remote-Setup-8K2P9-4QX7M-3ND6R-9T5W1-7BCD2-E (1).exe",
                     "Remote-Setup-8K2P9-4QX7M-3ND6R-9T5W1-7BCD2-E - Copy.exe",
                     "Remote-Setup-8k2p94qx7m3nd6r9t5w17bcd2e.exe"] {
            assert_eq!(code_from_filename(&PathBuf::from(name)).as_deref(),
                       Some("8K2P94QX7M3ND6R9T5W17BCD2E"), "{name}");
        }
    }
    #[test]
    fn redact_log_removes_secrets() {
        let log = "code 8K2P9-4QX7M-3ND6R-9T5W1-7BCD2-E plain 8K2P94QX7M3ND6R9T5W17BCD2E\n\
                   password=hunter2 token: abc123 rustdeskId=282510985 id 282510985\n\
                   install step: rustdesk failed exit=1";
        let r = redact_log(log);
        for secret in ["8K2P9", "hunter2", "abc123", "282510985"] {
            assert!(!r.contains(secret), "{secret} leaked in {r}");
        }
        assert!(r.contains("install step: rustdesk failed"));
    }
    #[test]
    fn filename_without_code() {
        assert_eq!(code_from_filename(&PathBuf::from("Remote-Setup.exe")), None);
        assert_eq!(code_from_filename(&PathBuf::from("setup.exe")), None);
        assert_eq!(normalize_code("short"), None);
        assert_eq!(normalize_code("8K2P9 4QX7M 3ND6R 9T5W1 7BCD2 E").as_deref(),
                   Some("8K2P94QX7M3ND6R9T5W17BCD2E"));
    }
}
