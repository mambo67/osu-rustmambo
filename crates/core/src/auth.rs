use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};

use crate::CoreError;

/// Computes the lowercase hex MD5 digest of `bytes`.
pub fn md5_hex(bytes: &[u8]) -> String {
    format!("{:x}", md5::compute(bytes))
}

/// Computes the lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex_digest(&Sha256::digest(bytes))
}

/// Hash a stream without allocating a buffer the size of the file.
pub fn sha256_reader(mut input: impl std::io::Read) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 32768];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            return Ok(hex_digest(&hash.finalize()));
        }
        hash.update(&buffer[..n]);
    }
}

fn hex_digest(digest: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Normalizes a username into a lowercase, underscore-joined safe name.
pub fn to_safe_name(username: &str) -> String {
    username.trim().to_lowercase().replace(' ', "_")
}

/// Computes the osu!stable client-compatible lowercase hex MD5 of a plaintext password.
pub fn plaintext_to_osu_md5(plaintext: &str) -> String {
    format!("{:x}", md5::compute(plaintext.as_bytes()))
}

/// Hashes an osu! MD5 password digest with Argon2id for persistent storage.
pub fn hash_osu_md5(password_md5: &str) -> Result<String, CoreError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password_md5.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| CoreError::PasswordHash(e.to_string()))
}

/// Hashes a plaintext web password by converting to osu! MD5 first so web and client logins match.
pub fn hash_plaintext_password(plaintext: &str) -> Result<String, CoreError> {
    hash_osu_md5(&plaintext_to_osu_md5(plaintext))
}

/// Verifies an incoming osu! MD5 password digest against a stored Argon2id PHC string.
pub fn verify_osu_md5(password_md5: &str, stored_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password_md5.as_bytes(), &parsed)
        .is_ok()
}

/// Verifies a plaintext password (from Web UI) against a stored Argon2id PHC string.
pub fn verify_plaintext_password(plaintext: &str, stored_hash: &str) -> bool {
    verify_osu_md5(&plaintext_to_osu_md5(plaintext), stored_hash)
}

#[cfg(test)]
mod tests {
    use super::sha256_hex;

    #[test]
    fn sha256_hex_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
