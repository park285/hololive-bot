use bytes::Bytes;
use hololive_shared::sha256::sha256;

pub(super) const SHARED_MAX_BYTES: usize = 8 << 20;
const HASH_BYTES: usize = 32;
const HEADER_BYTES: usize = HASH_BYTES + 3 * size_of::<u64>();
const PNG_SIGNATURE: &[u8] = &[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];

pub(super) fn content_hash(render_revision: u32, content: &str) -> [u8; HASH_BYTES] {
    sha256(format!("{render_revision}:{content}").as_bytes())
}

pub(super) fn is_card_image(data: &[u8]) -> bool {
    data.starts_with(PNG_SIGNATURE)
}

pub(super) fn encoded_size(image: &[u8]) -> Option<usize> {
    if !is_card_image(image) || image.len() > SHARED_MAX_BYTES - HEADER_BYTES {
        return None;
    }
    Some(HEADER_BYTES + image.len())
}

pub(super) fn encode(hash: &[u8; HASH_BYTES], image: &[u8]) -> Option<Vec<u8>> {
    let size = encoded_size(image)?;
    let mut record = Vec::with_capacity(size);
    record.extend_from_slice(hash);
    record.extend_from_slice(&(size as u64).to_be_bytes());
    record.extend_from_slice(&1_u64.to_be_bytes());
    record.extend_from_slice(&(image.len() as u64).to_be_bytes());
    record.extend_from_slice(image);
    Some(record)
}

pub(super) fn open(record: Vec<u8>, hash: &[u8; HASH_BYTES]) -> Option<Bytes> {
    let (header, image) = record.split_at_checked(HEADER_BYTES)?;
    let size = encoded_size(image)?;
    let (stored_hash, fields) = header.split_at(HASH_BYTES);
    let [total, count, length] = fields.as_chunks::<8>().0 else {
        return None;
    };
    if stored_hash != hash
        || u64::from_be_bytes(*total) != size as u64
        || u64::from_be_bytes(*count) != 1
        || u64::from_be_bytes(*length) != image.len() as u64
    {
        return None;
    }
    Some(Bytes::from(record).slice(HEADER_BYTES..))
}
