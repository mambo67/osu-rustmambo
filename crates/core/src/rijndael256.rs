//! Pure-Rust Rijndael-256 (256-bit block, 256-bit key) CBC decryptor
//! for osu!stable `/web/osu-submit-modular-selector.php` score payloads.

const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const INV_SBOX: [u8; 256] = [
    0x52, 0x09, 0x6a, 0xd5, 0x30, 0x36, 0xa5, 0x38, 0xbf, 0x40, 0xa3, 0x9e, 0x81, 0xf3, 0xd7, 0xfb,
    0x7c, 0xe3, 0x39, 0x82, 0x9b, 0x2f, 0xff, 0x87, 0x34, 0x8e, 0x43, 0x44, 0xc4, 0xde, 0xe9, 0xcb,
    0x54, 0x7b, 0x94, 0x32, 0xa6, 0xc2, 0x23, 0x3d, 0xee, 0x4c, 0x95, 0x0b, 0x42, 0xfa, 0xc3, 0x4e,
    0x08, 0x2e, 0xa1, 0x66, 0x28, 0xd9, 0x24, 0xb2, 0x76, 0x5b, 0xa2, 0x49, 0x6d, 0x8b, 0xd1, 0x25,
    0x72, 0xf8, 0xf6, 0x64, 0x86, 0x68, 0x98, 0x16, 0xd4, 0xa4, 0x5c, 0xcc, 0x5d, 0x65, 0xb6, 0x92,
    0x6c, 0x70, 0x48, 0x50, 0xfd, 0xed, 0xb9, 0xda, 0x5e, 0x15, 0x46, 0x57, 0xa7, 0x8d, 0x9d, 0x84,
    0x90, 0xd8, 0xab, 0x00, 0x8c, 0xbc, 0xd3, 0x0a, 0xf7, 0xe4, 0x58, 0x05, 0xb8, 0xb3, 0x45, 0x06,
    0xd0, 0x2c, 0x1e, 0x8f, 0xca, 0x3f, 0x0f, 0x02, 0xc1, 0xaf, 0xbd, 0x03, 0x01, 0x13, 0x8a, 0x6b,
    0x3a, 0x91, 0x11, 0x41, 0x4f, 0x67, 0xdc, 0xea, 0x97, 0xf2, 0xcf, 0xce, 0xf0, 0xb4, 0xe6, 0x73,
    0x96, 0xac, 0x74, 0x22, 0xe7, 0xad, 0x35, 0x85, 0xe2, 0xf9, 0x37, 0xe8, 0x1c, 0x75, 0xdf, 0x6e,
    0x47, 0xf1, 0x1a, 0x71, 0x1d, 0x29, 0xc5, 0x89, 0x6f, 0xb7, 0x62, 0x0e, 0xaa, 0x18, 0xbe, 0x1b,
    0xfc, 0x56, 0x3e, 0x4b, 0xc6, 0xd2, 0x79, 0x20, 0x9a, 0xdb, 0xc0, 0xfe, 0x78, 0xcd, 0x5a, 0xf4,
    0x1f, 0xdd, 0xa8, 0x33, 0x88, 0x07, 0xc7, 0x31, 0xb1, 0x12, 0x10, 0x59, 0x27, 0x80, 0xec, 0x5f,
    0x60, 0x51, 0x7f, 0xa9, 0x19, 0xb5, 0x4a, 0x0d, 0x2d, 0xe5, 0x7a, 0x9f, 0x93, 0xc9, 0x9c, 0xef,
    0xa0, 0xe0, 0x3b, 0x4d, 0xae, 0x2a, 0xf5, 0xb0, 0xc8, 0xeb, 0xbb, 0x3c, 0x83, 0x53, 0x99, 0x61,
    0x17, 0x2b, 0x04, 0x7e, 0xba, 0x77, 0xd6, 0x26, 0xe1, 0x69, 0x14, 0x63, 0x55, 0x21, 0x0c, 0x7d,
];

const NB: usize = 8; // 256-bit block = 8 columns
const NK: usize = 8; // 256-bit key = 8 words
const NR: usize = 14; // 14 rounds for 256-bit block/key

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        let hi = a & 0x80;
        a <<= 1;
        if hi != 0 {
            a ^= 0x1b;
        }
        b >>= 1;
    }
    p
}

fn expand_key(key: &[u8; 32]) -> [[u8; 32]; NR + 1] {
    let total_words = NB * (NR + 1); // 120 words
    let mut w = [[0u8; 4]; 120];
    for i in 0..NK {
        w[i] = [key[4 * i], key[4 * i + 1], key[4 * i + 2], key[4 * i + 3]];
    }

    let mut rcon = 1u8;
    for i in NK..total_words {
        let mut temp = w[i - 1];
        if i % NK == 0 {
            temp = [
                SBOX[temp[1] as usize] ^ rcon,
                SBOX[temp[2] as usize],
                SBOX[temp[3] as usize],
                SBOX[temp[0] as usize],
            ];
            rcon = gf_mul(rcon, 2);
        } else if i % NK == 4 {
            temp = [
                SBOX[temp[0] as usize],
                SBOX[temp[1] as usize],
                SBOX[temp[2] as usize],
                SBOX[temp[3] as usize],
            ];
        }
        for b in 0..4 {
            w[i][b] = w[i - NK][b] ^ temp[b];
        }
    }

    let mut round_keys = [[0u8; 32]; NR + 1];
    for (r, rk) in round_keys.iter_mut().enumerate() {
        for col in 0..NB {
            let word = w[r * NB + col];
            rk[4 * col..4 * col + 4].copy_from_slice(&word);
        }
    }
    round_keys
}

fn add_round_key(state: &mut [u8; 32], round_key: &[u8; 32]) {
    for (s, k) in state.iter_mut().zip(round_key.iter()) {
        *s ^= *k;
    }
}

fn inv_sub_bytes(state: &mut [u8; 32]) {
    for s in state.iter_mut() {
        *s = INV_SBOX[*s as usize];
    }
}

/// InvShiftRows for `Nb = 8`: row shifts are `[0, 1, 3, 4]` to the right.
fn inv_shift_rows(state: &mut [u8; 32]) {
    const SHIFTS: [usize; 4] = [0, 1, 3, 4];
    for (row, &shift) in SHIFTS.iter().enumerate() {
        if shift == 0 {
            continue;
        }
        let mut row_bytes = [0u8; NB];
        for col in 0..NB {
            row_bytes[col] = state[col * 4 + row];
        }
        for col in 0..NB {
            state[((col + shift) % NB) * 4 + row] = row_bytes[col];
        }
    }
}

fn inv_mix_columns(state: &mut [u8; 32]) {
    for col in 0..NB {
        let idx = col * 4;
        let a0 = state[idx];
        let a1 = state[idx + 1];
        let a2 = state[idx + 2];
        let a3 = state[idx + 3];

        state[idx] = gf_mul(a0, 14) ^ gf_mul(a1, 11) ^ gf_mul(a2, 13) ^ gf_mul(a3, 9);
        state[idx + 1] = gf_mul(a0, 9) ^ gf_mul(a1, 14) ^ gf_mul(a2, 11) ^ gf_mul(a3, 13);
        state[idx + 2] = gf_mul(a0, 13) ^ gf_mul(a1, 9) ^ gf_mul(a2, 14) ^ gf_mul(a3, 11);
        state[idx + 3] = gf_mul(a0, 11) ^ gf_mul(a1, 13) ^ gf_mul(a2, 9) ^ gf_mul(a3, 14);
    }
}

fn decrypt_block(block: &[u8; 32], round_keys: &[[u8; 32]; NR + 1]) -> [u8; 32] {
    let mut state = *block;
    add_round_key(&mut state, &round_keys[NR]);

    for round in (1..NR).rev() {
        inv_shift_rows(&mut state);
        inv_sub_bytes(&mut state);
        add_round_key(&mut state, &round_keys[round]);
        inv_mix_columns(&mut state);
    }

    inv_shift_rows(&mut state);
    inv_sub_bytes(&mut state);
    add_round_key(&mut state, &round_keys[0]);
    state
}

/// Decrypts a Rijndael-256-CBC payload and removes PKCS#7 padding.
pub fn decrypt_cbc_pkcs7(
    ciphertext: &[u8],
    key: &[u8; 32],
    iv: &[u8; 32],
) -> Result<Vec<u8>, &'static str> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(32) {
        return Err("ciphertext length must be a non-zero multiple of 32 bytes");
    }

    let round_keys = expand_key(key);
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev = *iv;

    for &block in ciphertext.as_chunks::<32>().0 {
        let mut plain = decrypt_block(&block, &round_keys);
        for (p, prev_byte) in plain.iter_mut().zip(prev.iter()) {
            *p ^= *prev_byte;
        }
        out.extend_from_slice(&plain);
        prev = block;
    }

    let pad = *out.last().ok_or("empty plaintext")? as usize;
    if pad == 0 || pad > 32 || pad > out.len() {
        return Err("invalid PKCS#7 padding");
    }
    if !out[out.len() - pad..].iter().all(|&b| b as usize == pad) {
        return Err("corrupted PKCS#7 padding");
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

fn sub_bytes(state: &mut [u8; 32]) {
    for s in state.iter_mut() {
        *s = SBOX[*s as usize];
    }
}

fn shift_rows(state: &mut [u8; 32]) {
    const SHIFTS: [usize; 4] = [0, 1, 3, 4];
    for (row, &shift) in SHIFTS.iter().enumerate() {
        if shift == 0 {
            continue;
        }
        let mut row_bytes = [0u8; NB];
        for col in 0..NB {
            row_bytes[col] = state[col * 4 + row];
        }
        for col in 0..NB {
            state[col * 4 + row] = row_bytes[(col + shift) % NB];
        }
    }
}

fn mix_columns(state: &mut [u8; 32]) {
    for col in 0..NB {
        let idx = col * 4;
        let a0 = state[idx];
        let a1 = state[idx + 1];
        let a2 = state[idx + 2];
        let a3 = state[idx + 3];
        state[idx] = gf_mul(a0, 2) ^ gf_mul(a1, 3) ^ a2 ^ a3;
        state[idx + 1] = a0 ^ gf_mul(a1, 2) ^ gf_mul(a2, 3) ^ a3;
        state[idx + 2] = a0 ^ a1 ^ gf_mul(a2, 2) ^ gf_mul(a3, 3);
        state[idx + 3] = gf_mul(a0, 3) ^ a1 ^ a2 ^ gf_mul(a3, 2);
    }
}

/// Encrypts a plaintext buffer using Rijndael-256 (256-bit block, 256-bit key) CBC + PKCS#7.
pub fn encrypt_cbc_pkcs7(plaintext: &[u8], key: &[u8; 32], iv: &[u8; 32]) -> Vec<u8> {
    let round_keys = expand_key(key);
    let pad = 32 - (plaintext.len() % 32);
    let mut padded = plaintext.to_vec();
    padded.extend(std::iter::repeat_n(pad as u8, pad));

    let mut out = Vec::with_capacity(padded.len());
    let mut prev = *iv;
    for chunk in padded.as_chunks::<32>().0 {
        let mut state = [0u8; 32];
        for i in 0..32 {
            state[i] = chunk[i] ^ prev[i];
        }
        add_round_key(&mut state, &round_keys[0]);
        for round_key in round_keys.iter().take(NR).skip(1) {
            sub_bytes(&mut state);
            shift_rows(&mut state);
            mix_columns(&mut state);
            add_round_key(&mut state, round_key);
        }
        sub_bytes(&mut state);
        shift_rows(&mut state);
        add_round_key(&mut state, &round_keys[NR]);
        out.extend_from_slice(&state);
        prev = state;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_cbc_score_payload() {
        let key = *b"osu!-scoreburgr---------20250101";
        let iv = [0x42u8; 32];
        let payload =
            b"deadbeef0123456789abcdef01234567:peppy:chk:100:5:1:20:2:0:50000:120:True:S:24:True:0";
        let cipher = encrypt_cbc_pkcs7(payload, &key, &iv);
        let plain = decrypt_cbc_pkcs7(&cipher, &key, &iv).unwrap();
        assert_eq!(plain, payload);
    }

    #[test]
    fn known_answer_and_edge_cases() {
        // Zero key/IV, empty plaintext -> one PKCS#7 padding block.
        let key = [0u8; 32];
        let iv = [0u8; 32];
        let cipher = encrypt_cbc_pkcs7(&[], &key, &iv);
        assert_eq!(cipher.len(), 32);
        assert_eq!(
            decrypt_cbc_pkcs7(&cipher, &key, &iv).unwrap(),
            Vec::<u8>::new()
        );
        // Roundtrip multiple sizes incl. non-multiple of 32.
        for len in [1usize, 31, 32, 33, 64, 100] {
            let plain: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let c = encrypt_cbc_pkcs7(&plain, &key, &iv);
            assert_eq!(c.len() % 32, 0);
            assert_eq!(decrypt_cbc_pkcs7(&c, &key, &iv).unwrap(), plain);
        }
        // Invalid lengths / padding rejected.
        assert!(decrypt_cbc_pkcs7(&[0u8; 16], &key, &iv).is_err());
        assert!(decrypt_cbc_pkcs7(&[], &key, &iv).is_err());
        let mut bad = encrypt_cbc_pkcs7(b"hello", &key, &iv);
        let last = bad.len() - 1;
        bad[last] ^= 0xff;
        assert!(decrypt_cbc_pkcs7(&bad, &key, &iv).is_err());
    }

    #[test]
    fn kat_reference_vectors_256_256() {
        // Independently verified Rijndael-256 (Nb=8, Nk=8, Nr=14) single-block KATs.
        let cases: [([u8; 32], [u8; 32], &str); 2] = [
            (
                [0u8; 32],
                [0u8; 32],
                "c6227e7740b7e53b5cb77865278eab0726f62366d9aabad908936123a1fc8af3",
            ),
            (
                std::array::from_fn(|i| i as u8),
                std::array::from_fn(|i| i as u8),
                "623d2bd4ca3796dc3d02ecf2f37fb637fd3da58509cebb67ab9265b04db51e7d",
            ),
        ];
        for (key, pt, expected_hex) in cases {
            let iv = [0u8; 32];
            let cbc = encrypt_cbc_pkcs7(&pt, &key, &iv);
            assert_eq!(cbc.len(), 64);
            let actual_hex: String = cbc[..32].iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(actual_hex, expected_hex);
            let rk = expand_key(&key);
            let mut block = [0u8; 32];
            block.copy_from_slice(&cbc[..32]);
            assert_eq!(decrypt_block(&block, &rk), pt);
        }
    }
}
