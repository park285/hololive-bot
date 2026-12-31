use std::io::{Read, Write};

use aws_lc_rs::cipher::{
    AES_128, DecryptionContext, EncryptionContext, PaddedBlockDecryptingKey,
    PaddedBlockEncryptingKey, UnboundCipherKey,
};
use aws_lc_rs::iv::FixedLength;
use flate2::Compression;
use flate2::bufread::GzDecoder;
use flate2::write::GzEncoder;
use zeroize::Zeroizing;

pub const UPSTREAM_LIMIT: usize = 2 * 1024 * 1024;
pub const EPOCH_TICKS: u64 = 621_355_968_000_000_000;
const GRPC_PREFIX_SIZE: usize = 5;
const SALT_OFFSET: usize = GRPC_PREFIX_SIZE + 4;
const GZIP_THRESHOLD: usize = 2048;
const AES_BLOCK_SIZE: usize = 16;
const MODE_PLAIN: u8 = 0;
const MODE_GZIP: u8 = 1;

const MD5_SHIFTS: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

const MD5_CONSTANTS: [u32; 64] = [
    0xd76a_a478,
    0xe8c7_b756,
    0x2420_70db,
    0xc1bd_ceee,
    0xf57c_0faf,
    0x4787_c62a,
    0xa830_4613,
    0xfd46_9501,
    0x6980_98d8,
    0x8b44_f7af,
    0xffff_5bb1,
    0x895c_d7be,
    0x6b90_1122,
    0xfd98_7193,
    0xa679_438e,
    0x49b4_0821,
    0xf61e_2562,
    0xc040_b340,
    0x265e_5a51,
    0xe9b6_c7aa,
    0xd62f_105d,
    0x0244_1453,
    0xd8a1_e681,
    0xe7d3_fbc8,
    0x21e1_cde6,
    0xc337_07d6,
    0xf4d5_0d87,
    0x455a_14ed,
    0xa9e3_e905,
    0xfcef_a3f8,
    0x676f_02d9,
    0x8d2a_4c8a,
    0xfffa_3942,
    0x8771_f681,
    0x6d9d_6122,
    0xfde5_380c,
    0xa4be_ea44,
    0x4bde_cfa9,
    0xf6bb_4b60,
    0xbebf_bc70,
    0x289b_7ec6,
    0xeaa1_27fa,
    0xd4ef_3085,
    0x0488_1d05,
    0xd9d4_d039,
    0xe6db_99e5,
    0x1fa2_7cf8,
    0xc4ac_5665,
    0xf429_2244,
    0x432a_ff97,
    0xab94_23a7,
    0xfc93_a039,
    0x655b_59c3,
    0x8f0c_cc92,
    0xffef_f47d,
    0x8584_5dd1,
    0x6fa8_7e4f,
    0xfe2c_e6e0,
    0xa301_4314,
    0x4e08_11a1,
    0xf753_7e82,
    0xbd3a_f235,
    0x2ad7_d2bb,
    0xeb86_d391,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CryptoError {
    GrpcFrame,
    EncryptedHeader,
    EncryptedBoundary,
    Cipher,
    Gzip,
    DecompressedLimit,
}

pub fn md5(parts: &[&[u8]]) -> Zeroizing<[u8; 16]> {
    let mut state = Zeroizing::new([0x6745_2301_u32, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476]);
    let mut block = Zeroizing::new([0u8; 64]);
    let mut buffered = 0usize;
    let mut total_bytes: u64 = 0;

    for &part in parts {
        total_bytes = total_bytes.wrapping_add(part.len() as u64);
        let mut slice = part;
        if buffered > 0 {
            let take = (64 - buffered).min(slice.len());
            block[buffered..buffered + take].copy_from_slice(&slice[..take]);
            buffered += take;
            slice = &slice[take..];
            if buffered == 64 {
                md5_compress(&mut state, &block);
                buffered = 0;
            }
        }
        let (full_blocks, rest) = slice.as_chunks::<64>();
        for full in full_blocks {
            md5_compress(&mut state, full);
        }
        if !rest.is_empty() {
            block[..rest.len()].copy_from_slice(rest);
            buffered = rest.len();
        }
    }

    block[buffered] = 0x80;
    buffered += 1;
    if buffered > 56 {
        block[buffered..].fill(0);
        md5_compress(&mut state, &block);
        block.fill(0);
    } else {
        block[buffered..56].fill(0);
    }
    block[56..64].copy_from_slice(&total_bytes.wrapping_mul(8).to_le_bytes());
    md5_compress(&mut state, &block);

    let mut out = Zeroizing::new([0u8; 16]);
    for (index, word) in state.iter().enumerate() {
        out[index * 4..(index + 1) * 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

fn md5_compress(state: &mut [u32; 4], block: &[u8; 64]) {
    let mut words = Zeroizing::new([0u32; 16]);
    for (index, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
        words[index] = u32::from_le_bytes(*chunk);
    }
    let [mut acc_a, mut acc_b, mut acc_c, mut acc_d] = *state;
    for round in 0..64 {
        let (mix, word_idx) = match round {
            0..=15 => ((acc_b & acc_c) | ((!acc_b) & acc_d), round),
            16..=31 => ((acc_d & acc_b) | ((!acc_d) & acc_c), (5 * round + 1) % 16),
            32..=47 => (acc_b ^ acc_c ^ acc_d, (3 * round + 5) % 16),
            _ => (acc_c ^ (acc_b | (!acc_d)), (7 * round) % 16),
        };
        let next = acc_a
            .wrapping_add(mix)
            .wrapping_add(MD5_CONSTANTS[round])
            .wrapping_add(words[word_idx]);
        acc_a = acc_d;
        acc_d = acc_c;
        acc_c = acc_b;
        acc_b = acc_b.wrapping_add(next.rotate_left(MD5_SHIFTS[round]));
    }
    state[0] = state[0].wrapping_add(acc_a);
    state[1] = state[1].wrapping_add(acc_b);
    state[2] = state[2].wrapping_add(acc_c);
    state[3] = state[3].wrapping_add(acc_d);
}

pub fn encrypt_proto(proto: &[u8], api_secret: &[u8], ticks: u64) -> Result<Vec<u8>, CryptoError> {
    if proto.is_empty() {
        return Ok(vec![0u8; GRPC_PREFIX_SIZE]);
    }
    if proto.len() <= GZIP_THRESHOLD {
        return seal(proto, MODE_PLAIN, api_secret, ticks);
    }
    let mut encoder = GzEncoder::new(
        Vec::with_capacity(proto.len().saturating_add(64)),
        Compression::default(),
    );
    encoder.write_all(proto).map_err(|_| CryptoError::Gzip)?;
    let compressed = Zeroizing::new(encoder.finish().map_err(|_| CryptoError::Gzip)?);
    seal(&compressed, MODE_GZIP, api_secret, ticks)
}

fn seal(payload: &[u8], mode: u8, api_secret: &[u8], ticks: u64) -> Result<Vec<u8>, CryptoError> {
    let salt = ticks.to_le_bytes();
    let mut sealed = Zeroizing::new(Vec::with_capacity(payload.len() + AES_BLOCK_SIZE));
    sealed.extend_from_slice(payload);

    let key_bytes = md5(&[api_secret]);
    let iv_bytes = md5(&[api_secret, &salt]);
    let unbound =
        UnboundCipherKey::new(&AES_128, key_bytes.as_slice()).map_err(|_| CryptoError::Cipher)?;
    let key = PaddedBlockEncryptingKey::cbc_pkcs7(unbound).map_err(|_| CryptoError::Cipher)?;
    key.less_safe_encrypt(
        &mut *sealed,
        EncryptionContext::Iv128(FixedLength::from(*iv_bytes)),
    )
    .map_err(|_| CryptoError::Cipher)?;

    let body_len = u32::try_from(4 + salt.len() + sealed.len()).map_err(|_| CryptoError::Cipher)?;
    let mut frame = Vec::with_capacity(GRPC_PREFIX_SIZE + 4 + salt.len() + sealed.len());
    frame.push(0);
    frame.extend_from_slice(&body_len.to_be_bytes());
    frame.extend_from_slice(&10u16.to_le_bytes());
    frame.push(mode);
    frame.push(8);
    frame.extend_from_slice(&salt);
    frame.extend_from_slice(&sealed);
    Ok(frame)
}

pub fn decrypt_proto(frame: &[u8], api_secret: &[u8]) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    if frame.len() < GRPC_PREFIX_SIZE || frame.len() > UPSTREAM_LIMIT || frame[0] != 0 {
        return Err(CryptoError::GrpcFrame);
    }
    let declared = u32::from_be_bytes([frame[1], frame[2], frame[3], frame[4]]) as usize;
    if declared != frame.len() - GRPC_PREFIX_SIZE {
        return Err(CryptoError::GrpcFrame);
    }
    if frame.len() == GRPC_PREFIX_SIZE {
        return Ok(Zeroizing::default());
    }
    if frame.len() < SALT_OFFSET {
        return Err(CryptoError::EncryptedHeader);
    }
    let header_len = usize::from(u16::from_le_bytes([frame[5], frame[6]]));
    let mode = frame[GRPC_PREFIX_SIZE + 2];
    let salt_len = usize::from(frame[GRPC_PREFIX_SIZE + 3]);
    let data_offset = SALT_OFFSET + salt_len;
    if mode > MODE_GZIP
        || data_offset != GRPC_PREFIX_SIZE + 2 + header_len
        || data_offset >= frame.len()
        || !(frame.len() - data_offset).is_multiple_of(16)
    {
        return Err(CryptoError::EncryptedBoundary);
    }

    let key_bytes = md5(&[api_secret]);
    let iv_bytes = md5(&[api_secret, &frame[SALT_OFFSET..data_offset]]);
    let unbound =
        UnboundCipherKey::new(&AES_128, key_bytes.as_slice()).map_err(|_| CryptoError::Cipher)?;
    let key = PaddedBlockDecryptingKey::cbc_pkcs7(unbound).map_err(|_| CryptoError::Cipher)?;
    let mut work = Zeroizing::new(frame[data_offset..].to_vec());
    let plain_len = key
        .decrypt(
            &mut work,
            DecryptionContext::Iv128(FixedLength::from(*iv_bytes)),
        )
        .map_err(|_| CryptoError::Cipher)?
        .len();
    work.truncate(plain_len);

    if mode == MODE_PLAIN {
        return Ok(work);
    }
    let mut decoder = GzDecoder::new(work.as_slice());
    let mut out = Zeroizing::new(Vec::new());
    decoder
        .by_ref()
        .take((UPSTREAM_LIMIT + 1) as u64)
        .read_to_end(&mut out)
        .map_err(|_| CryptoError::Gzip)?;
    if out.len() > UPSTREAM_LIMIT {
        return Err(CryptoError::DecompressedLimit);
    }
    if !decoder.into_inner().is_empty() {
        return Err(CryptoError::Gzip);
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
