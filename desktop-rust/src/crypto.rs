use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use p256::ecdh::diffie_hellman;
use p256::ecdsa::signature::{Signer, Verifier};
use p256::ecdsa::{Signature, SigningKey, VerifyingKey};
use p256::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey};
use p256::{PublicKey, SecretKey};
use pbkdf2::pbkdf2_hmac;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::protocol::{EncryptedEnvelope, PBKDF2_ITERATIONS};

const HKDF_SALT: &[u8] = b"directdesk-hkdf-salt-v1";
const HKDF_INFO: &[u8] = b"directdesk-sig-v1";

type HmacSha256 = Hmac<Sha256>;

pub fn b64_encode(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

pub fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    B64.decode(s.trim()).map_err(|e| format!("base64 decode error: {e}"))
}

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(sha256_bytes(data))
}

pub fn normalize_device_id(input: &str) -> String {
    input.chars().filter(|c| c.is_ascii_digit()).collect()
}

pub fn format_device_id(raw: &str) -> String {
    let d = normalize_device_id(raw);
    if d.len() == 9 {
        format!("{} {} {}", &d[0..3], &d[3..6], &d[6..9])
    } else {
        d
    }
}

pub fn is_valid_device_id(input: &str) -> bool {
    let d = normalize_device_id(input);
    d.len() == 9 && d.parse::<u64>().map(|v| v >= 100_000_000).unwrap_or(false)
}

pub fn generate_device_id() -> String {
    let mut buf = [0u8; 4];
    OsRng.fill_bytes(&mut buf);
    let val = u32::from_le_bytes(buf);
    let num = 100_000_000 + (val % 900_000_000);
    num.to_string()
}

pub fn compute_room_tag(device_id: &str) -> String {
    let normalized = normalize_device_id(device_id);
    sha256_hex(format!("directdesk-v1:room:{normalized}").as_bytes())
}

pub fn compute_key_fingerprint(pub_key_spki_b64: &str) -> String {
    match b64_decode(pub_key_spki_b64) {
        Ok(bytes) => sha256_hex(&bytes)[..8].to_uppercase(),
        Err(_) => "00000000".to_string(),
    }
}

pub fn compute_pairing_code(pub_key_a: &str, pub_key_b: &str) -> String {
    let mut pair = [pub_key_a, pub_key_b];
    pair.sort_unstable();
    let joined = format!("{}|{}", pair[0], pair[1]);
    let hash = sha256_bytes(joined.as_bytes());
    let val = (((hash[0] as u32) << 8) | (hash[1] as u32)) % 10_000;
    format!("{val:04}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredIdentity {
    pub pub_key_spki_b64: String,
    pub priv_key_pkcs8_b64: String,
}

pub fn generate_identity_keypair() -> Result<StoredIdentity, String> {
    let secret = SecretKey::random(&mut OsRng);
    let public = secret.public_key();
    let spki = public
        .to_public_key_der()
        .map_err(|e| format!("SPKI encode failed: {e}"))?;
    let pkcs8 = secret
        .to_pkcs8_der()
        .map_err(|e| format!("PKCS8 encode failed: {e}"))?;
    Ok(StoredIdentity {
        pub_key_spki_b64: b64_encode(spki.as_bytes()),
        priv_key_pkcs8_b64: b64_encode(pkcs8.as_bytes()),
    })
}

/// Produces a 64-byte IEEE P1363 (r || s) ECDSA-P256-SHA256 signature (matching WebCrypto & Android).
pub fn sign_with_identity(priv_key_pkcs8_b64: &str, data: &[u8]) -> Result<String, String> {
    let pkcs8_bytes = b64_decode(priv_key_pkcs8_b64)?;
    let secret = SecretKey::from_pkcs8_der(&pkcs8_bytes)
        .map_err(|e| format!("PKCS8 decode failed: {e}"))?;
    let signing_key = SigningKey::from(secret);
    let sig: Signature = signing_key.sign(data);
    Ok(b64_encode(&sig.to_bytes()))
}

pub fn verify_identity_signature(pub_key_spki_b64: &str, data: &[u8], signature_b64: &str) -> bool {
    let Ok(spki_bytes) = b64_decode(pub_key_spki_b64) else {
        return false;
    };
    let Ok(pub_key) = PublicKey::from_public_key_der(&spki_bytes) else {
        return false;
    };
    let Ok(sig_bytes) = b64_decode(signature_b64) else {
        return false;
    };
    let sig = if sig_bytes.len() == 64 {
        Signature::from_slice(&sig_bytes).ok()
    } else {
        Signature::from_der(&sig_bytes).ok()
    };
    let Some(sig) = sig else {
        return false;
    };
    let verifying_key = VerifyingKey::from(pub_key);
    verifying_key.verify(data, &sig).is_ok()
}

pub struct EphemeralEcdh {
    secret: SecretKey,
    pub pub_spki_b64: String,
}

impl EphemeralEcdh {
    pub fn generate() -> Result<Self, String> {
        let secret = SecretKey::random(&mut OsRng);
        let spki = secret
            .public_key()
            .to_public_key_der()
            .map_err(|e| format!("ECDH SPKI encode failed: {e}"))?;
        Ok(Self {
            secret,
            pub_spki_b64: b64_encode(spki.as_bytes()),
        })
    }

    pub fn derive_aes_key(&self, peer_pub_spki_b64: &str) -> Result<[u8; 32], String> {
        let peer_bytes = b64_decode(peer_pub_spki_b64)?;
        let peer_pub = PublicKey::from_public_key_der(&peer_bytes)
            .map_err(|e| format!("peer SPKI decode failed: {e}"))?;
        let shared = diffie_hellman(self.secret.to_nonzero_scalar(), peer_pub.as_affine());
        let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), shared.raw_secret_bytes().as_slice());
        let mut okm = [0u8; 32];
        hk.expand(HKDF_INFO, &mut okm)
            .map_err(|_| "HKDF expand failed".to_string())?;
        Ok(okm)
    }

    pub fn encrypt_payload<T: Serialize>(
        &self,
        peer_pub_spki_b64: &str,
        sender_session_id: &str,
        payload: &T,
        target_session_id: Option<&str>,
    ) -> Result<EncryptedEnvelope, String> {
        let key_bytes = self.derive_aes_key(peer_pub_spki_b64)?;
        let cipher = Aes256Gcm::new_from_slice(&key_bytes)
            .map_err(|_| "AES-GCM init failed".to_string())?;
        let mut iv = [0u8; 12];
        OsRng.fill_bytes(&mut iv);
        let plaintext =
            serde_json::to_vec(payload).map_err(|e| format!("JSON serialize error: {e}"))?;
        let ciphertext = cipher
            .encrypt(Nonce::from_slice(&iv), plaintext.as_slice())
            .map_err(|_| "AES-GCM encrypt failed".to_string())?;
        Ok(EncryptedEnvelope {
            v: 1,
            sender_session_id: sender_session_id.to_string(),
            target_session_id: target_session_id.map(str::to_string),
            eph_pub_spki_b64: self.pub_spki_b64.clone(),
            iv_b64: b64_encode(&iv),
            data_b64: b64_encode(&ciphertext),
        })
    }

    pub fn decrypt_payload<T: for<'de> Deserialize<'de>>(
        &self,
        envelope: &EncryptedEnvelope,
    ) -> Result<T, String> {
        let key_bytes = self.derive_aes_key(&envelope.eph_pub_spki_b64)?;
        let cipher = Aes256Gcm::new_from_slice(&key_bytes)
            .map_err(|_| "AES-GCM init failed".to_string())?;
        let iv = b64_decode(&envelope.iv_b64)?;
        if iv.len() != 12 {
            return Err("Invalid AES-GCM IV length".to_string());
        }
        let data = b64_decode(&envelope.data_b64)?;
        let plain = cipher
            .decrypt(Nonce::from_slice(&iv), data.as_slice())
            .map_err(|_| "AES-GCM decrypt failed".to_string())?;
        serde_json::from_slice(&plain).map_err(|e| format!("JSON parse error: {e}"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordRecord {
    pub salt_b64: String,
    pub verifier_b64: String,
    pub iterations: u32,
}

pub fn derive_password_verifier(password: &str, salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut out = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, iterations, &mut out);
    out
}

pub fn create_password_record(password: &str) -> PasswordRecord {
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    let verifier = derive_password_verifier(password, &salt, PBKDF2_ITERATIONS);
    PasswordRecord {
        salt_b64: b64_encode(&salt),
        verifier_b64: b64_encode(&verifier),
        iterations: PBKDF2_ITERATIONS,
    }
}

pub fn compute_challenge_hmac(verifier: &[u8], nonce: &[u8]) -> Result<String, String> {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(verifier)
        .map_err(|_| "HMAC init failed".to_string())?;
    mac.update(nonce);
    Ok(b64_encode(&mac.finalize().into_bytes()))
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn verify_challenge_response(
    record: &PasswordRecord,
    nonce_b64: &str,
    client_hmac_b64: &str,
) -> bool {
    let (Ok(verifier), Ok(nonce), Ok(client_mac)) = (
        b64_decode(&record.verifier_b64),
        b64_decode(nonce_b64),
        b64_decode(client_hmac_b64),
    ) else {
        return false;
    };
    let Ok(expected_b64) = compute_challenge_hmac(&verifier, &nonce) else {
        return false;
    };
    let Ok(expected) = b64_decode(&expected_b64) else {
        return false;
    };
    constant_time_eq(&expected, &client_mac)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut v = vec![0u8; len];
    OsRng.fill_bytes(&mut v);
    v
}

#[derive(Debug)]
struct RateEntry {
    count: u32,
    blocked_until_ms: u64,
}

#[derive(Debug)]
pub struct AuthRateLimiter {
    max_attempts: u32,
    cooldown_ms: u64,
    failures: HashMap<String, RateEntry>,
}

impl AuthRateLimiter {
    pub fn new(max_attempts: u32, cooldown_ms: u64) -> Self {
        Self {
            max_attempts,
            cooldown_ms,
            failures: HashMap::new(),
        }
    }

    pub fn is_blocked(&mut self, peer_key: &str, now: u64) -> (bool, u64) {
        if let Some(entry) = self.failures.get(peer_key) {
            if entry.blocked_until_ms > now {
                let rem = (entry.blocked_until_ms - now).div_ceil(1000);
                return (true, rem);
            }
            if entry.blocked_until_ms > 0 && entry.blocked_until_ms <= now {
                self.failures.remove(peer_key);
            }
        }
        (false, 0)
    }

    pub fn record_failure(&mut self, peer_key: &str, now: u64) -> (bool, u32) {
        let prev = self.failures.get(peer_key).map(|e| e.count).unwrap_or(0);
        let count = prev + 1;
        if count >= self.max_attempts {
            self.failures.insert(
                peer_key.to_string(),
                RateEntry {
                    count,
                    blocked_until_ms: now + self.cooldown_ms,
                },
            );
            (true, 0)
        } else {
            self.failures.insert(
                peer_key.to_string(),
                RateEntry {
                    count,
                    blocked_until_ms: 0,
                },
            );
            (false, self.max_attempts - count)
        }
    }

    pub fn record_success(&mut self, peer_key: &str) {
        self.failures.remove(peer_key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::SignalingPayload;

    #[test]
    fn device_id_formatting_and_validation() {
        assert_eq!(normalize_device_id("482 910-334"), "482910334");
        assert_eq!(format_device_id("482910334"), "482 910 334");
        assert!(is_valid_device_id("482 910 334"));
        assert!(!is_valid_device_id("082910334"));
        let generated = generate_device_id();
        assert!(is_valid_device_id(&generated));
    }

    #[test]
    fn ecdsa_p256_p1363_sign_and_verify() {
        let id = generate_identity_keypair().unwrap();
        let nonce = random_bytes(32);
        let sig_b64 = sign_with_identity(&id.priv_key_pkcs8_b64, &nonce).unwrap();
        assert_eq!(b64_decode(&sig_b64).unwrap().len(), 64);
        assert!(verify_identity_signature(&id.pub_key_spki_b64, &nonce, &sig_b64));
        let mut tampered = nonce.clone();
        tampered[0] ^= 0xff;
        assert!(!verify_identity_signature(&id.pub_key_spki_b64, &tampered, &sig_b64));
    }

    #[test]
    fn ecdh_hkdf_aes_gcm_roundtrip() {
        let alice = EphemeralEcdh::generate().unwrap();
        let bob = EphemeralEcdh::generate().unwrap();
        let payload = SignalingPayload::Offer {
            sdp: "v=0\r\ns=DirectDesk\r\n".to_string(),
        };
        let env = alice
            .encrypt_payload(&bob.pub_spki_b64, "s1", &payload, Some("s2"))
            .unwrap();
        let decoded: SignalingPayload = bob.decrypt_payload(&env).unwrap();
        match decoded {
            SignalingPayload::Offer { sdp } => assert_eq!(sdp, "v=0\r\ns=DirectDesk\r\n"),
            _ => panic!("unexpected variant"),
        }
    }

    #[test]
    fn pbkdf2_challenge_hmac_and_rate_limiter() {
        let mut salt = [0u8; 16];
        OsRng.fill_bytes(&mut salt);
        // Use reduced iterations in fast test while still verifying the exact verifier flow
        let verifier = derive_password_verifier("secret-pass", &salt, 10_000);
        let rec = PasswordRecord {
            salt_b64: b64_encode(&salt),
            verifier_b64: b64_encode(&verifier),
            iterations: 10_000,
        };
        let nonce = random_bytes(32);
        let nonce_b64 = b64_encode(&nonce);
        let client_verifier = derive_password_verifier("secret-pass", &salt, 10_000);
        let hmac = compute_challenge_hmac(&client_verifier, &nonce).unwrap();
        assert!(verify_challenge_response(&rec, &nonce_b64, &hmac));
        let wrong = compute_challenge_hmac(&[0u8; 32], &nonce).unwrap();
        assert!(!verify_challenge_response(&rec, &nonce_b64, &wrong));

        let mut rl = AuthRateLimiter::new(3, 60_000);
        assert_eq!(rl.record_failure("p1", 1000), (false, 2));
        assert_eq!(rl.record_failure("p1", 2000), (false, 1));
        assert_eq!(rl.record_failure("p1", 3000), (true, 0));
        assert!(rl.is_blocked("p1", 4000).0);
        assert!(!rl.is_blocked("p1", 70_000).0);
    }
}
