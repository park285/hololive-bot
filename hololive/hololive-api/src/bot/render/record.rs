use bytes::Bytes;
use hololive_render::schedulecard::MAX_PAGES;

use super::cache::Album;

pub(super) const SHARED_MAX_BYTES: usize = 8 << 20;
const HASH_BYTES: usize = 32;
const PNG_SIGNATURE: &[u8] = &[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
const JPEG_SIGNATURE: &[u8] = &[0xff, 0xd8, 0xff];

pub(super) fn is_card_image(data: &[u8]) -> bool {
    data.starts_with(JPEG_SIGNATURE) || data.starts_with(PNG_SIGNATURE)
}

pub(super) fn encoded_size(pages: &[Bytes]) -> Option<usize> {
    if pages.is_empty() || pages.len() > MAX_PAGES {
        return None;
    }
    let mut size = HASH_BYTES + 16 + 8 * pages.len();
    for page in pages {
        if page.len() > SHARED_MAX_BYTES.checked_sub(size)? {
            return None;
        }
        size += page.len();
    }
    Some(size)
}

pub(super) fn encode(hash: &[u8; HASH_BYTES], pages: &[Bytes]) -> Option<Vec<u8>> {
    let size = encoded_size(pages)?;
    let mut record = Vec::with_capacity(size);
    record.extend_from_slice(hash);
    record.extend_from_slice(&(size as u64).to_be_bytes());
    record.extend_from_slice(&(pages.len() as u64).to_be_bytes());
    for page in pages {
        record.extend_from_slice(&(page.len() as u64).to_be_bytes());
        record.extend_from_slice(page);
    }
    Some(record)
}

pub(super) fn open(record: Vec<u8>, hash: &[u8; HASH_BYTES]) -> Option<Album> {
    if record.len() <= HASH_BYTES || record[..HASH_BYTES] != hash[..] {
        return None;
    }
    decode(&Bytes::from(record).slice(HASH_BYTES..))
}

fn be_u64(data: &[u8]) -> Option<u64> {
    data.first_chunk::<8>().map(|b| u64::from_be_bytes(*b))
}

pub(super) fn decode(body: &Bytes) -> Option<Album> {
    let declared = be_u64(body)?;
    let bounded = body.len() >= 16 && body.len() <= SHARED_MAX_BYTES - HASH_BYTES;
    if !bounded || declared != (body.len() + HASH_BYTES) as u64 {
        return None;
    }
    let count = be_u64(&body[8..])?;
    if count == 0 || count > MAX_PAGES as u64 {
        return None;
    }
    let mut rest = body.slice(16..);
    let mut pages = Vec::new();
    for _ in 0..count {
        let size = usize::try_from(be_u64(&rest)?).ok()?;
        rest = rest.slice(8..);
        if size > rest.len() || !is_card_image(&rest[..size]) {
            return None;
        }
        pages.push(rest.slice(..size));
        rest = rest.slice(size..);
    }
    rest.is_empty().then_some(pages)
}
