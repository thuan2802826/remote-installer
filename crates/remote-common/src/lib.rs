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
