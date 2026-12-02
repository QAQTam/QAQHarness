
use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use rusqlite::{Connection, OptionalExtension, params};

const COMPRESSED_MAGIC: [u8; 4] = [0xFF, b'Q', b'Z', b'1'];
const COMPRESS_MIN_BYTES: usize = 2048;
const COMPRESS_MIN_SAVINGS: usize = 64;

fn is_compressible_media_type(media_type: &str) -> bool {
    let essence = media_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim();
    essence
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("text/"))
        || essence.eq_ignore_ascii_case("application/json")
        || essence.eq_ignore_ascii_case("application/xml")
        || essence.eq_ignore_ascii_case("application/javascript")
        || essence.eq_ignore_ascii_case("application/typescript")
        || essence.eq_ignore_ascii_case("application/toml")
        || essence.eq_ignore_ascii_case("application/yaml")
        || essence.eq_ignore_ascii_case("application/x-yaml")
        || essence.eq_ignore_ascii_case("application/x-sh")
        || essence.eq_ignore_ascii_case("image/svg+xml")
        || essence
            .rsplit_once('+')
            .is_some_and(|(_, suffix)| {
                suffix.eq_ignore_ascii_case("json") || suffix.eq_ignore_ascii_case("xml")
            })
}

fn encode_stored_bytes(media_type: &str, raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() < COMPRESS_MIN_BYTES || !is_compressible_media_type(media_type) {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len() / 2 + COMPRESSED_MAGIC.len());
    out.extend_from_slice(&COMPRESSED_MAGIC);
    let mut encoder = DeflateEncoder::new(out, Compression::fast());
    if encoder.write_all(raw).is_err() {
        return None;
    }
    let out = encoder.finish().ok()?;
    (out.len() + COMPRESS_MIN_SAVINGS < raw.len()).then_some(out)
}

fn decode_stored_bytes(media_type: &str, stored: Vec<u8>) -> rusqlite::Result<Vec<u8>> {
    if !is_compressible_media_type(media_type) || !stored.starts_with(&COMPRESSED_MAGIC) {
        return Ok(stored);
    }
    let mut decoder = DeflateDecoder::new(&stored[COMPRESSED_MAGIC.len()..]);
    let mut plain = Vec::with_capacity(stored.len().saturating_mul(3));
    decoder.read_to_end(&mut plain).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Blob,
            Box::new(error),
        )
    })?;
    Ok(plain)
}

pub fn bare_content_id(content_id: &str) -> &str {
    content_id.strip_prefix("sha256:").unwrap_or(content_id)
}

pub fn canonical_content_ref(content_id: &str) -> String {
    format!("sha256:{}", bare_content_id(content_id))
}

pub fn put_session_content(
    conn: &Connection,
    session_id: &str,
    content_id: &str,
    media_type: &str,
    bytes: &[u8],
    truncated: bool,
) -> rusqlite::Result<()> {
    let compressed = encode_stored_bytes(media_type, bytes);
    let stored: &[u8] = compressed.as_deref().unwrap_or(bytes);
    conn.execute(
        "INSERT INTO session_contents (session_id, content_id, media_type, bytes, truncated)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(session_id, content_id) DO UPDATE SET
             media_type = excluded.media_type,
             bytes = excluded.bytes,
             truncated = excluded.truncated",
        params![
            session_id,
            bare_content_id(content_id),
            media_type,
            stored,
            truncated
        ],
    )?;
    Ok(())
}

pub fn get_session_content(
    conn: &Connection,
    session_id: &str,
    content_id: &str,
) -> rusqlite::Result<Option<(String, Vec<u8>, bool)>> {
    let row = conn
        .query_row(
            "SELECT media_type, bytes, truncated FROM session_contents
             WHERE session_id = ?1 AND content_id IN (?2, 'sha256:' || ?2)",
            params![session_id, bare_content_id(content_id)],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, i64>(2)? != 0,
                ))
            },
        )
        .optional()?;
    match row {
        Some((media_type, stored, truncated)) => {
            let plain = decode_stored_bytes(&media_type, stored)?;
            Ok(Some((media_type, plain, truncated)))
        }
        None => Ok(None),
    }
}

pub fn copy_session_content(
    conn: &Connection,
    source_session_id: &str,
    target_session_id: &str,
    content_id: &str,
) -> rusqlite::Result<bool> {
    let bare = bare_content_id(content_id);
    let copied = conn.execute(
        "INSERT INTO session_contents (session_id, content_id, media_type, bytes, truncated)
         SELECT ?1, ?2, media_type, bytes, truncated
         FROM session_contents
         WHERE session_id = ?3 AND content_id IN (?2, 'sha256:' || ?2)
         LIMIT 1
         ON CONFLICT(session_id, content_id) DO UPDATE SET
             media_type = excluded.media_type,
             bytes = excluded.bytes,
             truncated = excluded.truncated",
        params![target_session_id, bare, source_session_id],
    )?;
    Ok(copied > 0)
}

pub fn session_content_owners(
    conn: &Connection,
    content_id: &str,
) -> rusqlite::Result<Vec<String>> {

    let mut statement = conn.prepare(
        "SELECT DISTINCT session_id FROM session_contents
         WHERE content_id IN (?1, 'sha256:' || ?1) ORDER BY session_id",
    )?;
    let rows = statement.query_map([bare_content_id(content_id)], |row| row.get(0))?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::{COMPRESSED_MAGIC, decode_stored_bytes, encode_stored_bytes};

    #[test]
    fn large_text_compresses_strongly_and_roundtrips_while_images_stay_raw() {
        let log_text = "Compiling qaqh-session v27.0.0 (/home/qaqtam/项目/QAQHarness/core/crates/qaqh-session)\n"
            .repeat(400);
        let compressed = encode_stored_bytes("text/plain; charset=utf-8", log_text.as_bytes())
            .expect("32 KiB text must compress");
        assert!(compressed.starts_with(&COMPRESSED_MAGIC));
        assert!(
            compressed.len() * 5 < log_text.len(),
            "expected >=5x compression ratio, got {} -> {}",
            log_text.len(),
            compressed.len()
        );
        let decoded = decode_stored_bytes("text/plain; charset=utf-8", compressed)
            .expect("decode compressed");
        assert_eq!(decoded, log_text.as_bytes());

        assert!(encode_stored_bytes("image/png", log_text.as_bytes()).is_none());
        assert!(encode_stored_bytes("application/octet-stream", log_text.as_bytes()).is_none());
        assert!(encode_stored_bytes("text/plain", b"tiny").is_none());
        assert_eq!(
            decode_stored_bytes("text/plain", b"legacy plain row".to_vec()).expect("legacy"),
            b"legacy plain row"
        );
        let mut raw_bin = COMPRESSED_MAGIC.to_vec();
        raw_bin.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(
            decode_stored_bytes("application/octet-stream", raw_bin.clone()).expect("raw bin"),
            raw_bin
        );
        let mut corrupt = COMPRESSED_MAGIC.to_vec();
        corrupt.extend_from_slice(&[0xFF, 0x00, 0xAA, 0xBB]);
        assert!(decode_stored_bytes("text/plain", corrupt).is_err());
    }
}
