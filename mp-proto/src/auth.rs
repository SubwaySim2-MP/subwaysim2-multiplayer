//! Server passwords: a challenge-response login on the WebSocket connection, so the
//! password itself never goes over the wire (a TLS proxy or a tunnel in between sees only
//! the proof).
//!
//! Text messages on the connection (JSON), before any game datagram:
//!   client -> {"type": "challenge"}
//!   server -> {"type": "challenge", "nonce": "<64 hex digits>"}   (random, one use)
//!   client -> {"type": "auth", "proof": "<HMAC-SHA256(key = password, message = nonce), hex>"}
//!   server -> {"type": "auth", "ok": true}  or  {"type": "auth", "ok": false, "error": "..."}
//! The server's `{"type": "info"}` answer says `"password": true` when one is needed.

use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

fn mac(password: &str, nonce: &str) -> HmacSha256 {
    let mut m = HmacSha256::new_from_slice(password.as_bytes()).expect("HMAC takes any key length");
    m.update(nonce.as_bytes());
    m
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

/// The client's answer to a challenge.
pub fn proof(password: &str, nonce: &str) -> String {
    hex(&mac(password, nonce).finalize().into_bytes())
}

/// The server's check of a proof (constant time).
pub fn verify(password: &str, nonce: &str, proof: &str) -> bool {
    match unhex(proof.trim()) {
        Some(bytes) => mac(password, nonce).verify_slice(&bytes).is_ok(),
        None => false,
    }
}

/// A short name for a player's key, for the host: tells the same player under any name,
/// without giving the key away.
pub fn key_tag(key: &str) -> String {
    hex(&<Sha256 as sha2::Digest>::digest(key.as_bytes())[..3])
}

/// A nonce from 32 random bytes.
pub fn nonce_from(bytes: &[u8; 32]) -> String {
    hex(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_and_verify() {
        // RFC 4231 test case 2: key "Jefe", data "what do ya want for nothing?"
        assert_eq!(
            proof("Jefe", "what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        let n = nonce_from(&[7u8; 32]);
        assert_eq!(n.len(), 64);
        let p = proof("geheim", &n);
        assert!(verify("geheim", &n, &p));
        assert!(verify("geheim", &n, &p.to_uppercase()));
        assert!(!verify("Geheim", &n, &p));
        assert!(!verify("geheim", &nonce_from(&[8u8; 32]), &p));
        assert!(!verify("geheim", &n, "zz"));
        assert!(!verify("geheim", &n, ""));
    }
}
