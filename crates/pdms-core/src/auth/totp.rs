// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! RFC 6238 TOTP (SHA-1, 6 digits, 30 s) with ±1 step skew and replay protection.

use totp_rs::{Algorithm, Builder, Secret, Totp};

use crate::error::{CoreError, CoreResult};

const STEP: u64 = 30;

pub fn generate_secret() -> Vec<u8> {
    crate::crypto::random_bytes::<20>().to_vec()
}

fn totp(secret: &[u8], issuer: &str, account: &str) -> CoreResult<Totp> {
    // otpauth labels may not contain ':'.
    let clean = |s: &str| s.replace(':', "-");
    Builder::new()
        .with_algorithm(Algorithm::SHA1)
        .with_digits(6)
        .with_skew(1)
        .with_step_duration(STEP)
        .with_secret(secret)
        .with_issuer(Some(clean(issuer)))
        .with_account_name(clean(account))
        .build()
        .map_err(CoreError::internal)
}

/// `otpauth://` URI for authenticator apps.
pub fn provisioning_uri(secret: &[u8], issuer: &str, account: &str) -> CoreResult<String> {
    totp(secret, issuer, account)?
        .to_url()
        .map_err(CoreError::internal)
}

pub fn secret_base32(secret: &[u8]) -> String {
    Secret::from(secret).to_base32()
}

/// Returns the matched time step if `code` is valid at `unix_time` and newer
/// than `last_step`.
pub fn verify(secret: &[u8], code: &str, unix_time: u64, last_step: Option<i64>) -> Option<i64> {
    let code = code.trim();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let t = totp(secret, "pdms", "user").ok()?;
    let current = unix_time / STEP;
    [current.saturating_sub(1), current, current + 1]
        .into_iter()
        .filter(|step| last_step.is_none_or(|last| i64::try_from(*step).is_ok_and(|s| s > last)))
        .find(|step| {
            let expected = t.generate(step * STEP).to_string();
            subtle::ConstantTimeEq::ct_eq(expected.as_bytes(), code.as_bytes()).into()
        })
        .and_then(|step| i64::try_from(step).ok())
}

/// The current code, for tests and the demo.
pub fn current_code(secret: &[u8], unix_time: u64) -> CoreResult<String> {
    Ok(totp(secret, "pdms", "user")?
        .generate(unix_time)
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_current_and_adjacent_steps_once() {
        let s = generate_secret();
        let now = 1_800_000_000;
        let code = current_code(&s, now).unwrap();
        let step = verify(&s, &code, now, None).unwrap();
        assert_eq!(step, (now / 30) as i64);
        assert_eq!(verify(&s, &code, now, Some(step)), None, "replay rejected");
        assert!(
            verify(&s, &code, now + 30, None).is_some(),
            "one step of skew allowed"
        );
        assert!(verify(&s, &code, now + 90, None).is_none());
        assert!(verify(&s, "12345", now, None).is_none());
    }

    /// Values from RFC 6238 (its SHA-1 secret, last 6 digits) and from the
    /// library version before totp-rs 6. Authenticator apps already set up
    /// must keep working.
    #[test]
    fn codes_and_uris_stay_the_same_across_library_updates() {
        let s = b"12345678901234567890";
        for (time, code) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_234_567_890, "005924"),
            (20_000_000_000, "353130"),
        ] {
            assert_eq!(current_code(s, time).unwrap(), code);
            assert!(verify(s, code, time, None).is_some());
        }
        assert_eq!(secret_base32(s), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        assert_eq!(
            provisioning_uri(s, "Example Org: PDMS", "a.b+c@example.org").unwrap(),
            "otpauth://totp/Example%20Org-%20PDMS:a.b%2Bc%40example.org\
             ?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=Example%20Org-%20PDMS"
        );
    }

    #[test]
    fn provisioning_uri_sanitizes_labels() {
        let uri = provisioning_uri(&generate_secret(), "Org: PDMS", "a@b.org").unwrap();
        assert!(uri.starts_with("otpauth://totp/"));
        assert!(!uri.contains("Org:"));
    }
}
