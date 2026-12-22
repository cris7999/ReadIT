//! The ciphers that PDF uses, over the primitives of RustCrypto.

use aes::cipher::array::Array;
use aes::cipher::consts::U16;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aes::{Aes128, Aes256};
use sha2::{Digest, Sha256, Sha384, Sha512};

pub(super) const BLOCK: usize = 16;
type Block = Array<u8, U16>;

/// RC4, which encrypts and decrypts alike. It is broken, and only here to
/// read old files. `key` is not empty.
pub(super) fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut state: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut j = 0u8;
    for i in 0..256 {
        j = j.wrapping_add(state[i]).wrapping_add(key[i % key.len()]);
        state.swap(i, usize::from(j));
    }
    let (mut i, mut j) = (0u8, 0u8);
    let next = |byte: &u8| {
        i = i.wrapping_add(1);
        j = j.wrapping_add(state[usize::from(i)]);
        state.swap(usize::from(i), usize::from(j));
        let sum = state[usize::from(i)].wrapping_add(state[usize::from(j)]);
        byte ^ state[usize::from(sum)]
    };
    data.iter().map(next).collect()
}

/// A key of AES, of one of the two sizes that PDF uses.
pub(super) enum AesKey {
    Short([u8; 16]),
    Long([u8; 32]),
}

impl AesKey {
    /// Encrypts whole blocks, chained from `start`; what is left is dropped.
    pub(super) fn encrypt(&self, start: [u8; BLOCK], data: &[u8]) -> Vec<u8> {
        match self {
            AesKey::Short(key) => chain(&Aes128::new(key.into()), start, data),
            AesKey::Long(key) => chain(&Aes256::new(key.into()), start, data),
        }
    }

    /// Undoes [`AesKey::encrypt`].
    pub(super) fn decrypt(&self, start: [u8; BLOCK], data: &[u8]) -> Vec<u8> {
        match self {
            AesKey::Short(key) => unchain(&Aes128::new(key.into()), start, data),
            AesKey::Long(key) => unchain(&Aes256::new(key.into()), start, data),
        }
    }

    /// Data as PDF keeps it: after its random start, and filled up to whole
    /// blocks with bytes that say how many they are.
    pub(super) fn seal(&self, start: [u8; BLOCK], data: &[u8]) -> Vec<u8> {
        let fill = BLOCK - data.len() % BLOCK;
        let mut filled = data.to_vec();
        filled.resize(data.len() + fill, fill as u8);
        let mut sealed = start.to_vec();
        sealed.extend(self.encrypt(start, &filled));
        sealed
    }

    /// Undoes [`AesKey::seal`]. Damaged data gives what can be read.
    pub(super) fn unseal(&self, sealed: &[u8]) -> Vec<u8> {
        let Some((start, data)) = sealed.split_first_chunk() else {
            return Vec::new();
        };
        let mut data = self.decrypt(*start, data);
        let fill = data.last().map_or(0, |last| usize::from(*last));
        if (1..=BLOCK).contains(&fill) {
            data.truncate(data.len() - fill);
        }
        data
    }
}

fn chain(
    cipher: &impl BlockCipherEncrypt<BlockSize = U16>,
    start: [u8; BLOCK],
    data: &[u8],
) -> Vec<u8> {
    let mut last = Block::from(start);
    let mut out = Vec::with_capacity(data.len());
    for block in data.as_chunks::<BLOCK>().0 {
        last.iter_mut().zip(block).for_each(|(a, b)| *a ^= b);
        cipher.encrypt_block(&mut last);
        out.extend_from_slice(&last);
    }
    out
}

fn unchain(
    cipher: &impl BlockCipherDecrypt<BlockSize = U16>,
    start: [u8; BLOCK],
    data: &[u8],
) -> Vec<u8> {
    let sealed = data.as_chunks::<BLOCK>().0;
    let mut blocks: Vec<Block> = sealed.iter().map(|block| Block::from(*block)).collect();
    // All at once, the processor does several together.
    cipher.decrypt_blocks(&mut blocks);
    let before = std::iter::once(&start).chain(sealed);
    let clear = blocks.iter().zip(before);
    clear
        .flat_map(|(block, before)| std::array::from_fn::<u8, BLOCK, _>(|i| block[i] ^ before[i]))
        .collect()
}

pub(super) fn md5(parts: &[&[u8]]) -> [u8; 16] {
    let mut hash = md5::Md5::new();
    parts.iter().for_each(|part| hash.update(part));
    hash.finalize().into()
}

pub(super) fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    parts.iter().for_each(|part| hash.update(part));
    hash.finalize().into()
}

/// The slow hash of PDF 2.0 (ISO 32000-2 §7.6.4.3.4, algorithm 2.B).
pub(super) fn slow_hash(password: &[u8], salt: &[u8], user: &[u8]) -> [u8; 32] {
    let mut hash = sha256(&[password, salt, user]).to_vec();
    let mut round = 0;
    loop {
        round += 1;
        let once = [password, &hash, user].concat();
        let (key, start) = (first_block(&hash), first_block(&hash[BLOCK..]));
        let mixed = AesKey::Short(key).encrypt(start, &once.repeat(64));
        let sum: u32 = mixed.iter().take(BLOCK).map(|byte| u32::from(*byte)).sum();
        hash = match sum % 3 {
            0 => Sha256::digest(&mixed).to_vec(),
            1 => Sha384::digest(&mixed).to_vec(),
            _ => Sha512::digest(&mixed).to_vec(),
        };
        let last = mixed.last().map_or(0, |last| u32::from(*last));
        if round >= 64 && last + 32 <= round {
            break;
        }
    }
    std::array::from_fn(|i| hash[i])
}

/// The first bytes of a hash, which has more.
fn first_block(hash: &[u8]) -> [u8; BLOCK] {
    std::array::from_fn(|i| hash[i])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rc4_gives_the_known_result() {
        let sealed = rc4(b"Key", b"Plaintext");
        assert_eq!(
            sealed,
            [0xBB, 0xF3, 0x16, 0xE8, 0xD9, 0x40, 0xAF, 0x0A, 0xD3]
        );
        assert_eq!(rc4(b"Key", &sealed), b"Plaintext");
    }

    #[test]
    fn what_is_sealed_can_be_unsealed() {
        for key in [AesKey::Short([7; 16]), AesKey::Long([9; 32])] {
            for length in [0, 1, 15, 16, 17, 100] {
                let data: Vec<u8> = (0..length).collect();
                let sealed = key.seal([3; BLOCK], &data);
                assert_eq!(sealed.len() % BLOCK, 0);
                assert!(sealed.len() > data.len() + BLOCK);
                assert_eq!(key.unseal(&sealed), data);
            }
        }
    }

    #[test]
    fn damaged_data_gives_what_can_be_read() {
        let key = AesKey::Short([7; 16]);
        let sealed = key.seal([3; BLOCK], b"0123456789abcdef and more");
        assert_eq!(key.unseal(&sealed[..40]), b"0123456789abcdef");
        assert_eq!(key.unseal(&sealed[..16]), b"");
        assert_eq!(key.unseal(b"short"), b"");
    }
}
