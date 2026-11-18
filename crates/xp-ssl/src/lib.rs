//! TLS certificate handling for sites: validation of uploaded certificates
//! ("existing certificate" mode) and generation of self-signed ones.
//!
//! Validation follows the plan: the private key must match the certificate,
//! every site domain must be covered by a SAN, and the certificate must be
//! currently valid.

use rustls::crypto::ring::sign::any_supported_type;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde::Serialize;
use x509_parser::prelude::*;
use xp_core::{Error, Result, now_ts};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CertInfo {
    pub subject: String,
    pub issuer: String,
    pub san: Vec<String>,
    pub not_before: i64,
    pub not_after: i64,
    pub self_signed: bool,
}

impl CertInfo {
    pub fn days_left(&self, now: i64) -> i64 {
        (self.not_after - now).div_euclid(86_400)
    }
}

/// PEM material ready to be written by the agent.
#[derive(Debug, Clone)]
pub struct Bundle {
    /// Leaf certificate followed by the chain.
    pub fullchain_pem: String,
    pub private_key_pem: String,
    pub info: CertInfo,
}

/// Validates and normalises an uploaded certificate.
///
/// `chain_pem` may be empty when `cert_pem` already contains the chain.
pub fn validate_custom(cert_pem: &str, key_pem: &str, chain_pem: &str, domains: &[String]) -> Result<Bundle> {
    let mut certs = parse_certs(cert_pem)?;
    certs.extend(parse_certs_allow_empty(chain_pem)?);
    let leaf = certs.first().ok_or_else(|| Error::invalid("no certificate found"))?;

    let info = inspect(leaf)?;
    let now = now_ts();
    if info.not_before > now {
        return Err(Error::invalid("the certificate is not valid yet"));
    }
    if info.not_after <= now {
        return Err(Error::invalid("the certificate has expired"));
    }
    for d in domains {
        if !info.san.iter().any(|s| san_covers(s, d)) {
            return Err(Error::invalid(format!("the certificate does not cover {d} (it is valid for: {})", info.san.join(", "))));
        }
    }
    key_matches(leaf, key_pem)?;

    let mut fullchain = String::new();
    for c in &certs {
        fullchain.push_str(&pem_encode("CERTIFICATE", c));
    }
    Ok(Bundle { fullchain_pem: fullchain, private_key_pem: normalise_key(key_pem)?, info })
}

/// Summary of the first certificate in `pem` (for monitoring existing certs).
pub fn describe(pem: &str) -> Result<CertInfo> {
    let certs = parse_certs(pem)?;
    inspect(certs.first().ok_or_else(|| Error::invalid("no certificate found"))?)
}

/// Self-signed certificate for development or until a real one is issued.
pub fn self_signed(domains: &[String], days: u32) -> Result<Bundle> {
    if domains.is_empty() {
        return Err(Error::invalid("at least one domain is required"));
    }
    let mut params = rcgen::CertificateParams::new(domains.to_vec()).map_err(|e| Error::invalid(format!("domains: {e}")))?;
    let now = now_ts();
    params.not_before = rcgen::date_time_ymd(1970, 1, 1) + std::time::Duration::from_secs((now - 86_400).max(0) as u64);
    params.not_after = rcgen::date_time_ymd(1970, 1, 1) + std::time::Duration::from_secs((now + i64::from(days) * 86_400) as u64);
    params.distinguished_name.push(rcgen::DnType::CommonName, domains[0].clone());
    let key = rcgen::KeyPair::generate().map_err(Error::internal)?;
    let cert = params.self_signed(&key).map_err(Error::internal)?;
    let fullchain_pem = cert.pem();
    let info = describe(&fullchain_pem)?;
    Ok(Bundle { fullchain_pem, private_key_pem: key.serialize_pem(), info })
}

/// A fresh ECDSA key and a certificate request for `hostnames`, for a CA that signs on request
/// (Cloudflare Origin CA). The key never leaves this process except to be stored with the certificate.
pub fn request_for(hostnames: &[String]) -> Result<(String, String)> {
    if hostnames.is_empty() {
        return Err(Error::invalid("at least one host name is required"));
    }
    let params = rcgen::CertificateParams::new(hostnames.to_vec()).map_err(|e| Error::invalid(format!("host names: {e}")))?;
    let key = rcgen::KeyPair::generate().map_err(Error::internal)?;
    let csr = params.serialize_request(&key).map_err(Error::internal)?;
    Ok((csr.pem().map_err(Error::internal)?, key.serialize_pem()))
}

// ---- internals ------------------------------------------------------------

fn parse_certs(pem: &str) -> Result<Vec<CertificateDer<'static>>> {
    let certs = parse_certs_allow_empty(pem)?;
    if certs.is_empty() {
        return Err(Error::invalid("no PEM certificate found (expected -----BEGIN CERTIFICATE-----)"));
    }
    Ok(certs)
}

fn parse_certs_allow_empty(pem: &str) -> Result<Vec<CertificateDer<'static>>> {
    if pem.len() > 256 * 1024 {
        return Err(Error::invalid("certificate data is too large"));
    }
    CertificateDer::pem_slice_iter(pem.as_bytes())
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| Error::invalid(format!("invalid certificate PEM: {e}")))
}

fn inspect(der: &CertificateDer<'_>) -> Result<CertInfo> {
    let (_, cert) = X509Certificate::from_der(der.as_ref()).map_err(|e| Error::invalid(format!("cannot parse certificate: {e}")))?;
    let mut san = Vec::new();
    if let Ok(Some(ext)) = cert.subject_alternative_name() {
        for n in &ext.value.general_names {
            if let GeneralName::DNSName(d) = n {
                san.push(d.to_ascii_lowercase());
            }
        }
    }
    if san.is_empty() {
        // legacy certificates: fall back to the common name
        if let Some(cn) = cert.subject().iter_common_name().next().and_then(|a| a.as_str().ok()) {
            san.push(cn.to_ascii_lowercase());
        }
    }
    Ok(CertInfo {
        subject: cert.subject().to_string(),
        issuer: cert.issuer().to_string(),
        san,
        not_before: cert.validity().not_before.timestamp(),
        not_after: cert.validity().not_after.timestamp(),
        self_signed: cert.subject() == cert.issuer(),
    })
}

/// RFC 6125 style: a wildcard covers exactly one extra left-most label.
fn san_covers(san: &str, domain: &str) -> bool {
    let (san, domain) = (san.to_ascii_lowercase(), domain.to_ascii_lowercase());
    if san == domain {
        return true;
    }
    match (san.strip_prefix("*."), domain.strip_prefix("*.")) {
        (Some(_), Some(_)) => false, // a wildcard site name needs the identical wildcard SAN
        (Some(base), None) => domain.split_once('.').is_some_and(|(label, rest)| !label.is_empty() && rest == base),
        _ => false,
    }
}

fn key_matches(leaf: &CertificateDer<'_>, key_pem: &str) -> Result<()> {
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|_| Error::invalid("no private key found in PEM (PKCS#8, PKCS#1 or SEC1)"))?;
    let signing = any_supported_type(&key).map_err(|e| Error::invalid(format!("unsupported or malformed private key: {e}")))?;
    let spki = signing.public_key().ok_or_else(|| Error::invalid("cannot derive the public key from this private key type"))?;
    let (_, cert) = X509Certificate::from_der(leaf.as_ref()).map_err(|e| Error::invalid(format!("cannot parse certificate: {e}")))?;
    if cert.tbs_certificate.subject_pki.raw == spki.as_ref() {
        Ok(())
    } else {
        Err(Error::invalid("the private key does not match the certificate"))
    }
}

/// Re-encodes the key as PEM so what lands on disk is always a clean single block.
fn normalise_key(key_pem: &str) -> Result<String> {
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).map_err(|_| Error::invalid("invalid private key"))?;
    let label = match &key {
        PrivateKeyDer::Pkcs1(_) => "RSA PRIVATE KEY",
        PrivateKeyDer::Sec1(_) => "EC PRIVATE KEY",
        _ => "PRIVATE KEY",
    };
    Ok(pem_encode(label, key.secret_der()))
}

fn pem_encode(label: &str, der: impl AsRef<[u8]>) -> String {
    const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let data = der.as_ref();
    let mut b64 = String::with_capacity(data.len() * 4 / 3 + 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                b64.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                b64.push('=');
            }
        }
    }
    let mut out = format!("-----BEGIN {label}-----\n");
    for line in b64.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(line).unwrap_or_default());
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Vec<String> {
        vec![s.to_string()]
    }

    #[test]
    fn self_signed_round_trips_through_validation() {
        let b = self_signed(&["example.com".into(), "www.example.com".into()], 30).unwrap();
        assert!(b.info.self_signed);
        assert_eq!(b.info.san, ["example.com", "www.example.com"]);
        assert!((29..=31).contains(&b.info.days_left(now_ts())));

        let v = validate_custom(&b.fullchain_pem, &b.private_key_pem, "", &["example.com".into(), "www.example.com".into()]).unwrap();
        assert_eq!(v.info, b.info);
        assert!(v.private_key_pem.starts_with("-----BEGIN PRIVATE KEY-----"));
        assert_eq!(v.fullchain_pem.matches("BEGIN CERTIFICATE").count(), 1);
    }

    #[test]
    fn a_certificate_request_comes_with_its_own_key() {
        let (csr, key) = request_for(&["example.com".into(), "*.example.com".into()]).unwrap();
        assert!(csr.starts_with("-----BEGIN CERTIFICATE REQUEST-----"), "{csr}");
        assert!(key.starts_with("-----BEGIN PRIVATE KEY-----"));
        assert_ne!(request_for(&d("example.com")).unwrap().1, key, "every request gets a new key");
        assert!(request_for(&[]).is_err());
    }

    #[test]
    fn key_must_match_certificate() {
        let a = self_signed(&d("example.com"), 10).unwrap();
        let b = self_signed(&d("example.com"), 10).unwrap();
        let err = validate_custom(&a.fullchain_pem, &b.private_key_pem, "", &d("example.com")).unwrap_err();
        assert!(err.detail().contains("does not match"), "{err}");
    }

    #[test]
    fn domains_must_be_covered() {
        let c = self_signed(&d("example.com"), 10).unwrap();
        let err = validate_custom(&c.fullchain_pem, &c.private_key_pem, "", &d("other.org")).unwrap_err();
        assert!(err.detail().contains("does not cover other.org"), "{err}");
    }

    #[test]
    fn wildcard_rules() {
        assert!(san_covers("*.example.com", "a.example.com"));
        assert!(san_covers("EXAMPLE.com", "example.com"));
        assert!(!san_covers("*.example.com", "example.com"), "wildcard does not cover the apex");
        assert!(!san_covers("*.example.com", "a.b.example.com"), "one label only");
        assert!(san_covers("*.example.com", "*.example.com"), "a wildcard site needs the identical wildcard SAN");
        assert!(!san_covers("*.example.com", "*.other.com"));
        assert!(!san_covers("*.example.com", ".example.com"));
        let w = self_signed(&d("*.example.com"), 10).unwrap();
        assert!(validate_custom(&w.fullchain_pem, &w.private_key_pem, "", &d("shop.example.com")).is_ok());
    }

    #[test]
    fn garbage_and_oversized_input_is_rejected() {
        let c = self_signed(&d("example.com"), 10).unwrap();
        assert!(validate_custom("not a cert", &c.private_key_pem, "", &d("example.com")).is_err());
        assert!(validate_custom(&c.fullchain_pem, "not a key", "", &d("example.com")).is_err());
        assert!(validate_custom(&"x".repeat(300_000), &c.private_key_pem, "", &d("example.com")).is_err());
        assert!(self_signed(&[], 10).is_err());
    }

    #[test]
    fn expired_certificates_are_refused() {
        let mut params = rcgen::CertificateParams::new(vec!["old.example.com".to_string()]).unwrap();
        params.not_before = rcgen::date_time_ymd(2020, 1, 1);
        params.not_after = rcgen::date_time_ymd(2021, 1, 1);
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        let err = validate_custom(&cert.pem(), &key.serialize_pem(), "", &d("old.example.com")).unwrap_err();
        assert!(err.detail().contains("expired"), "{err}");
    }

    #[test]
    fn pem_encoder_matches_rustls_parser() {
        for len in [0usize, 1, 2, 3, 4, 47, 48, 49, 200] {
            let data: Vec<u8> = (0..len as u32).map(|i| (i * 7 + 3) as u8).collect();
            let pem = pem_encode("CERTIFICATE", &data);
            let back: Vec<_> = CertificateDer::pem_slice_iter(pem.as_bytes()).collect::<std::result::Result<_, _>>().unwrap();
            assert_eq!(back.len(), 1);
            assert_eq!(back[0].as_ref(), &data[..], "len {len}");
        }
    }
}
