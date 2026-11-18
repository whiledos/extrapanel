//! Password hashing with argon2id (RustCrypto defaults: 19 MiB, 2 passes).

use std::sync::OnceLock;

use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use xp_core::{Error, Result};

pub const MIN_LEN: usize = 10;
pub const MAX_LEN: usize = 256;

/// Policy for new passwords. Length matters more than composition rules; the
/// upper bound keeps the hashing cost of a request bounded.
pub fn validate_new(password: &str, username: &str) -> Result<()> {
    let chars = password.chars().count();
    if chars < MIN_LEN {
        return Err(Error::invalid(format!("password must be at least {MIN_LEN} characters")));
    }
    if password.len() > MAX_LEN {
        return Err(Error::invalid(format!("password must be at most {MAX_LEN} bytes")));
    }
    if password.trim().is_empty() {
        return Err(Error::invalid("password must not be blank"));
    }
    if password.eq_ignore_ascii_case(username) {
        return Err(Error::invalid("password must differ from the username"));
    }
    Ok(())
}

/// Hashes to a PHC string (`$argon2id$v=19$...`) with a random salt.
pub fn hash(password: &str) -> Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| Error::internal(format!("password hashing: {e}")))
}

/// Constant-time verification; a malformed stored hash simply fails.
pub fn verify(password: &str, phc: &str) -> bool {
    match PasswordHash::new(phc) {
        Ok(parsed) => Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok(),
        Err(_) => false,
    }
}

/// Burns the same CPU as a real verification. Used when the user does not
/// exist so response time does not reveal which usernames are valid.
pub fn verify_dummy(password: &str) {
    static DUMMY: OnceLock<String> = OnceLock::new();
    let phc = DUMMY.get_or_init(|| hash("dummy-password-for-timing").unwrap_or_default());
    let _ = verify(password, phc);
}

/// `hash` on the blocking pool (argon2 is deliberately slow).
pub async fn hash_async(password: String) -> Result<String> {
    tokio::task::spawn_blocking(move || hash(&password)).await.map_err(Error::internal)?
}

pub async fn verify_async(password: String, phc: String) -> bool {
    tokio::task::spawn_blocking(move || verify(&password, &phc)).await.unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_and_verify() {
        let h = hash("correct horse battery").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify("correct horse battery", &h));
        assert!(!verify("wrong horse battery", &h));
        assert!(!verify("anything", "not-a-phc-string"));
        assert_ne!(h, hash("correct horse battery").unwrap(), "salted");
    }

    #[test]
    fn policy() {
        assert!(validate_new("short", "admin").is_err());
        assert!(validate_new("          ", "admin").is_err());
        assert!(validate_new("administrator", "Administrator").is_err());
        assert!(validate_new(&"x".repeat(300), "admin").is_err());
        assert!(validate_new("a long enough passphrase", "admin").is_ok());
    }
}
