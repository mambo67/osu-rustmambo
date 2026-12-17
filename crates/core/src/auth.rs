use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};

use crate::CoreError;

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

/// Runs CPU-heavy Argon2 work on a dedicated OS thread so Tokio workers are
/// never blocked. (Core has no tokio dependency; a tiny waker future keeps
/// `Cargo.lock` unchanged. Server callers additionally gate concurrency
/// with a semaphore.)
async fn run_blocking<T, F>(work: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};

    struct Shared<T> {
        result: Mutex<Option<T>>,
        waker: Mutex<Option<Waker>>,
    }
    struct BlockingFuture<T> {
        shared: Arc<Shared<T>>,
    }
    impl<T> Future for BlockingFuture<T> {
        type Output = T;
        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
            if let Some(value) = self.shared.result.lock().unwrap().take() {
                return Poll::Ready(value);
            }
            *self.shared.waker.lock().unwrap() = Some(cx.waker().clone());
            // Re-check after registering the waker to avoid a missed wake.
            if let Some(value) = self.shared.result.lock().unwrap().take() {
                return Poll::Ready(value);
            }
            Poll::Pending
        }
    }

    let shared = Arc::new(Shared {
        result: Mutex::new(None),
        waker: Mutex::new(None),
    });
    let thread_shared = Arc::clone(&shared);
    std::thread::spawn(move || {
        let value = work();
        *thread_shared.result.lock().unwrap() = Some(value);
        if let Some(waker) = thread_shared.waker.lock().unwrap().take() {
            waker.wake();
        }
    });
    BlockingFuture { shared }.await
}

/// Async `hash_plaintext_password` (Argon2 off the async runtime).
pub async fn hash_plaintext_password_async(plaintext: String) -> Result<String, CoreError> {
    run_blocking(move || hash_plaintext_password(&plaintext)).await
}

/// Async `verify_osu_md5` (Argon2 off the async runtime).
pub async fn verify_osu_md5_async(password_md5: String, stored_hash: String) -> bool {
    run_blocking(move || verify_osu_md5(&password_md5, &stored_hash)).await
}

/// Async `verify_plaintext_password` (Argon2 off the async runtime).
pub async fn verify_plaintext_password_async(plaintext: String, stored_hash: String) -> bool {
    run_blocking(move || verify_plaintext_password(&plaintext, &stored_hash)).await
}
