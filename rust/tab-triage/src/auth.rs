//! The pairing handshake's crypto: HMAC-SHA-256 proofs over two nonces, hex
//! encoding and random bytes. See "Handshake" in `docs/protocol.md`.

use anyhow::{Result, anyhow};
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

const DAEMON_LABEL: &str = "tab-triage/daemon/v1";
const EXTENSION_LABEL: &str = "tab-triage/extension/v1";

/// Length in hex chars of a handshake nonce (16 random bytes).
pub const NONCE_HEX_LEN: usize = 32;

pub fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 0xf) as usize] as char);
    }
    s
}

/// Decode hex (either case). None for odd length or a non-hex char.
pub fn hex_decode(s: &str) -> Option<Vec<u8>> {
    fn nibble(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    }
    let bytes = s.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    bytes
        .chunks(2)
        .map(|pair| Some(nibble(pair[0])? << 4 | nibble(pair[1])?))
        .collect()
}

pub fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|e| anyhow!("reading random bytes: {e}"))?;
    Ok(buf)
}

/// A fresh nonce: 16 random bytes as 32 lowercase hex chars.
pub fn new_nonce() -> Result<String> {
    Ok(hex_encode(&random_bytes::<16>()?))
}

/// Whether `s` has the shape of a nonce: 32 hex chars.
pub fn is_nonce(s: &str) -> bool {
    s.len() == NONCE_HEX_LEN && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn mac(key: &[u8], label: &str, client_nonce: &str, server_nonce: &str) -> HmacSha256 {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(format!("{label}:{client_nonce}:{server_nonce}").as_bytes());
    mac
}

/// What the daemon sends in `auth.challenge`.
pub fn daemon_proof(key: &[u8], client_nonce: &str, server_nonce: &str) -> String {
    hex_encode(
        &mac(key, DAEMON_LABEL, client_nonce, server_nonce)
            .finalize()
            .into_bytes(),
    )
}

/// What the extension must send in `auth.proof` (the extension computes it;
/// the daemon only verifies it).
#[cfg(test)]
pub fn extension_proof(key: &[u8], client_nonce: &str, server_nonce: &str) -> String {
    hex_encode(
        &mac(key, EXTENSION_LABEL, client_nonce, server_nonce)
            .finalize()
            .into_bytes(),
    )
}

/// Check the extension's proof in constant time.
pub fn verify_extension_proof(
    key: &[u8],
    client_nonce: &str,
    server_nonce: &str,
    proof: &str,
) -> bool {
    let Some(given) = hex_decode(proof) else {
        return false;
    };
    mac(key, EXTENSION_LABEL, client_nonce, server_nonce)
        .verify_slice(&given)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
    const CLIENT: &str = "00112233445566778899aabbccddeeff";
    const SERVER: &str = "ffeeddccbbaa99887766554433221100";

    #[test]
    fn protocol_test_vector() {
        let key = hex_decode(SECRET).unwrap();
        assert_eq!(
            daemon_proof(&key, CLIENT, SERVER),
            "06c9fbadb1b44f89b60190981c340cb65724a8662114f8f778288b9114129783"
        );
        let ext = extension_proof(&key, CLIENT, SERVER);
        assert_eq!(
            ext,
            "09a38fc6cee5d56c6fe1037bddfd45a92b04cc306553671fbf6ac21ebf7b6700"
        );
        assert!(verify_extension_proof(&key, CLIENT, SERVER, &ext));
        assert!(verify_extension_proof(
            &key,
            CLIENT,
            SERVER,
            &ext.to_uppercase()
        ));
    }

    #[test]
    fn wrong_proofs_fail() {
        let key = hex_decode(SECRET).unwrap();
        // The daemon's proof is not the extension's.
        let daemon = daemon_proof(&key, CLIENT, SERVER);
        assert!(!verify_extension_proof(&key, CLIENT, SERVER, &daemon));
        // Swapped nonces, another key, garbage, truncation.
        let ext = extension_proof(&key, CLIENT, SERVER);
        assert!(!verify_extension_proof(&key, SERVER, CLIENT, &ext));
        assert!(!verify_extension_proof(&[0u8; 32], CLIENT, SERVER, &ext));
        assert!(!verify_extension_proof(&key, CLIENT, SERVER, "zz"));
        assert!(!verify_extension_proof(&key, CLIENT, SERVER, &ext[..62]));
        assert!(!verify_extension_proof(&key, CLIENT, SERVER, ""));
    }

    #[test]
    fn hex_round_trip() {
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(hex_decode(&hex_encode(&bytes)).unwrap(), bytes);
        assert_eq!(hex_encode(&[0x0f, 0xa0]), "0fa0");
        assert_eq!(hex_decode("0FA0").unwrap(), vec![0x0f, 0xa0]);
        assert_eq!(hex_decode("abc"), None);
        assert_eq!(hex_decode("gg"), None);
    }

    #[test]
    fn nonces() {
        let a = new_nonce().unwrap();
        let b = new_nonce().unwrap();
        assert!(is_nonce(&a) && is_nonce(&b));
        assert_ne!(a, b);
        assert!(is_nonce(CLIENT));
        assert!(!is_nonce("00112233"));
        assert!(!is_nonce("zz112233445566778899aabbccddeeff"));
    }
}
