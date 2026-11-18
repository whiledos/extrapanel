//! Authenticated encryption for secrets stored in the database (TOTP secrets,
//! integration tokens, environment variables).
//!
//! The master key lives in `/etc/extrapanel/master.key`, readable only by the
//! panel's own account (mode 0600). It protects against database leaks and
//! stray backups, not against someone who already controls the panel process.
//!
//! Format: `v1.<base64url(nonce24 || ciphertext+tag)>`, XChaCha20-Poly1305,
//! with a caller-supplied *context* bound as associated data so a sealed
//! value cannot be replayed for a different purpose.

use std::path::Path;

use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use xp_core::{Error, Result};

const VERSION: &str = "v1.";
const NONCE_LEN: usize = 24;

#[derive(Clone)]
pub struct MasterKey([u8; 32]);

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MasterKey(..)")
    }
}

impl MasterKey {
    pub fn generate() -> Result<Self> {
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).map_err(|e| Error::internal(format!("os randomness unavailable: {e}")))?;
        Ok(Self(key))
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Loads the key file, creating it (mode 0600) on first run.
    pub fn load_or_create(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let raw = STANDARD.decode(text.trim()).map_err(|_| Error::Internal(format!("{}: not valid base64", path.display())))?;
                let bytes: [u8; 32] = raw.try_into().map_err(|_| Error::Internal(format!("{}: key must be 32 bytes", path.display())))?;
                Ok(Self(bytes))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let key = Self::generate()?;
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                write_private(path, STANDARD.encode(key.0).as_bytes())?;
                Ok(key)
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn seal(&self, plaintext: &[u8], context: &str) -> Result<String> {
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|e| Error::internal(format!("os randomness unavailable: {e}")))?;
        let cipher = XChaCha20Poly1305::new_from_slice(&self.0).map_err(Error::internal)?;
        let ct = cipher
            .encrypt(&XNonce::from(nonce), Payload { msg: plaintext, aad: context.as_bytes() })
            .map_err(|_| Error::Internal("encryption failed".into()))?;
        let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Ok(format!("{VERSION}{}", URL_SAFE_NO_PAD.encode(out)))
    }

    pub fn open(&self, sealed: &str, context: &str) -> Result<Vec<u8>> {
        let bad = || Error::invalid("secret cannot be decrypted (wrong key, context or corrupted data)");
        let body = sealed.strip_prefix(VERSION).ok_or_else(bad)?;
        let raw = URL_SAFE_NO_PAD.decode(body).map_err(|_| bad())?;
        if raw.len() < NONCE_LEN + 16 {
            return Err(bad());
        }
        let (nonce, ct) = raw.split_at(NONCE_LEN);
        let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| bad())?;
        let cipher = XChaCha20Poly1305::new_from_slice(&self.0).map_err(Error::internal)?;
        cipher.decrypt(&XNonce::from(nonce), Payload { msg: ct, aad: context.as_bytes() }).map_err(|_| bad())
    }

    pub fn seal_str(&self, plaintext: &str, context: &str) -> Result<String> {
        self.seal(plaintext.as_bytes(), context)
    }

    pub fn open_str(&self, sealed: &str, context: &str) -> Result<String> {
        String::from_utf8(self.open(sealed, context)?).map_err(|_| Error::invalid("secret is not valid UTF-8"))
    }
}

/// Creates the file with owner-only permissions from the start (no window in
/// which it is world-readable).
fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_open_round_trip() {
        let key = MasterKey::generate().unwrap();
        let sealed = key.seal_str("JBSWY3DPEHPK3PXP", "totp").unwrap();
        assert!(sealed.starts_with("v1."));
        assert!(!sealed.contains("JBSWY"));
        assert_eq!(key.open_str(&sealed, "totp").unwrap(), "JBSWY3DPEHPK3PXP");
        assert_ne!(sealed, key.seal_str("JBSWY3DPEHPK3PXP", "totp").unwrap(), "random nonce");
    }

    #[test]
    fn wrong_key_context_or_tampering_fails() {
        let key = MasterKey::generate().unwrap();
        let sealed = key.seal_str("secret", "totp").unwrap();
        assert!(MasterKey::generate().unwrap().open_str(&sealed, "totp").is_err());
        assert!(key.open_str(&sealed, "other-purpose").is_err());
        let mut tampered = sealed.clone();
        tampered.push('A');
        assert!(key.open_str(&tampered, "totp").is_err());
        assert!(key.open_str("garbage", "totp").is_err());
        assert!(key.open_str("v1.", "totp").is_err());
    }

    #[test]
    fn key_file_is_created_once_and_reloaded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("etc").join("master.key");
        let a = MasterKey::load_or_create(&path).unwrap();
        let b = MasterKey::load_or_create(&path).unwrap();
        assert_eq!(a.0, b.0);
        std::fs::write(&path, "bm90IDMyIGJ5dGVz").unwrap();
        assert!(MasterKey::load_or_create(&path).is_err(), "wrong length must not be silently replaced");
    }
}
