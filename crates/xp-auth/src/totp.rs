//! TOTP (RFC 6238, SHA-1, 6 digits, 30 s, ±1 step) enrolment and verification.

use qrcode::{QrCode, render::svg};
use totp_rs::{Builder, Secret, Totp};
use xp_core::{Error, Result};

use crate::secrets::MasterKey;

/// AAD for a secret that is still being enrolled (not yet confirmed).
const CTX_ENROLL: &str = "totp-enroll";
/// AAD for a confirmed secret stored on a user row.
pub const CTX_STORED: &str = "totp";

const ISSUER: &str = "ExtraPanel";

/// What the setup wizard shows while the user adds the account to an
/// authenticator app. Nothing here is persisted: the secret travels back from
/// the browser as an encrypted blob together with the first valid code.
#[derive(Debug, Clone)]
pub struct Enrollment {
    pub secret_base32: String,
    pub otpauth_url: String,
    pub qr_svg: String,
    /// Opaque, encrypted `secret` to be sent back to [`confirm`].
    pub sealed: String,
}

pub fn begin(key: &MasterKey, account: &str) -> Result<Enrollment> {
    let secret_base32 = Secret::generate().to_base32();
    let totp = build(&secret_base32, account)?;
    let otpauth_url = totp.to_url().map_err(|e| Error::internal(format!("totp: {e}")))?;
    let qr_svg = QrCode::new(otpauth_url.as_bytes())
        .map_err(Error::internal)?
        .render::<svg::Color<'_>>()
        .min_dimensions(220, 220)
        .quiet_zone(true)
        .build();
    let sealed = key.seal_str(&secret_base32, CTX_ENROLL)?;
    Ok(Enrollment { secret_base32, otpauth_url, qr_svg, sealed })
}

/// Checks the first code and returns the secret re-sealed for storage on the
/// user row. Fails if the code is wrong, so a typo can never lock the admin out.
pub fn confirm(key: &MasterKey, sealed_enrollment: &str, code: &str) -> Result<String> {
    let secret = key.open_str(sealed_enrollment, CTX_ENROLL)?;
    if !check(&secret, "admin", code)? {
        return Err(Error::invalid("the verification code is incorrect"));
    }
    key.seal_str(&secret, CTX_STORED)
}

/// Verifies `code` against a secret stored on a user row.
pub fn verify_stored(key: &MasterKey, sealed_secret: &str, account: &str, code: &str) -> Result<bool> {
    let secret = key.open_str(sealed_secret, CTX_STORED)?;
    check(&secret, account, code)
}

fn check(secret_base32: &str, account: &str, code: &str) -> Result<bool> {
    let code = code.trim();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(false);
    }
    Ok(build(secret_base32, account)?.check_current(code).is_some())
}

fn build(secret_base32: &str, account: &str) -> Result<Totp> {
    // `Secret` dereferences to its raw bytes
    let bytes = Secret::try_from_base32(secret_base32).map(|s| s.to_vec()).map_err(|e| Error::internal(format!("totp secret: {e:?}")))?;
    // account names must not contain ':' (it separates issuer and account in otpauth URLs)
    let account: String = account.chars().filter(|c| *c != ':').collect();
    Builder::new()
        .with_secret(bytes)
        .with_account_name(if account.is_empty() { "admin".to_string() } else { account })
        .with_issuer(Some(ISSUER))
        .build()
        .map_err(|e| Error::internal(format!("totp: {e}")))
}

/// Current valid code for a stored secret (tests and the CLI only).
#[cfg(test)]
pub(crate) fn current_code(secret_base32: &str) -> String {
    build(secret_base32, "admin").unwrap().generate_current().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enrol_confirm_verify() {
        let key = MasterKey::generate().unwrap();
        let e = begin(&key, "alice").unwrap();
        assert!(e.otpauth_url.starts_with("otpauth://totp/"));
        assert!(e.otpauth_url.contains("ExtraPanel"));
        assert!(e.qr_svg.contains("<svg"));

        // a code from a different secret is refused, the right one yields a storable secret
        let other = begin(&key, "bob").unwrap();
        assert!(confirm(&key, &e.sealed, &current_code(&other.secret_base32)).is_err());
        let code = current_code(&e.secret_base32);
        let stored = confirm(&key, &e.sealed, &code).unwrap();

        assert!(verify_stored(&key, &stored, "alice", &current_code(&e.secret_base32)).unwrap());
        assert!(!verify_stored(&key, &stored, "alice", "12345").unwrap(), "length check");
        assert!(!verify_stored(&key, &stored, "alice", "abcdef").unwrap(), "digits only");
    }

    #[test]
    fn enrolment_blob_cannot_be_used_as_stored_secret() {
        let key = MasterKey::generate().unwrap();
        let e = begin(&key, "alice").unwrap();
        assert!(verify_stored(&key, &e.sealed, "alice", "123456").is_err(), "context binding");
    }
}
