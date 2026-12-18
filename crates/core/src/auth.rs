use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};

use crate::CoreError;

/// Computes the lowercase hex MD5 digest of `bytes`.
pub fn md5_hex(bytes: &[u8]) -> String {
    format!("{:x}", md5::compute(bytes))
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
