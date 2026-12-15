use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use k256::schnorr::signature::hazmat::{PrehashSigner, PrehashVerifier};
use k256::schnorr::{Signature, SigningKey, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, Mutex, Notify};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use crate::crypto::{compute_room_tag, sha256_bytes, EphemeralEcdh};
use crate::protocol::{
    EncryptedEnvelope, SignalingPayload, UnencryptedHandshakeSignal, NOSTR_EPHEMERAL_KIND,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NostrEvent {
    pub id: String,
    pub pubkey: String,
    pub created_at: u64,
    pub kind: u16,
    pub tags: Vec<Vec<String>>,
    pub content: String,
    pub sig: String,
}

pub fn serialize_nostr_event(
    pubkey: &str,
    created_at: u64,
    kind: u16,
    tags: &[Vec<String>],
    content: &str,
) -> String {
    json!([0, pubkey, created_at, kind, tags, content]).to_string()
}

pub fn create_ephemeral_room_event(
    signing_key: &SigningKey,
    room_tag: &str,
    content: &str,
    created_at: u64,
) -> Result<NostrEvent, String> {
    let pubkey = hex::encode(signing_key.verifying_key().to_bytes());
    let tags = vec![vec!["t".to_string(), room_tag.to_string()]];
    let serialized = serialize_nostr_event(&pubkey, created_at, NOSTR_EPHEMERAL_KIND, &tags, content);
    let id_bytes = sha256_bytes(serialized.as_bytes());
    let id = hex::encode(id_bytes);
    let sig: Signature = signing_key
        .sign_prehash(&id_bytes)
        .map_err(|e| format!("BIP-340 sign failed: {e}"))?;
    Ok(NostrEvent {
        id,
        pubkey,
        created_at,
        kind: NOSTR_EPHEMERAL_KIND,
        tags,
        content: content.to_string(),
        sig: hex::encode(sig.to_bytes()),
    })
}

pub fn verify_nostr_event(ev: &NostrEvent) -> bool {
    let serialized =
        serialize_nostr_event(&ev.pubkey, ev.created_at, ev.kind, &ev.tags, &ev.content);
    let id_bytes = sha256_bytes(serialized.as_bytes());
    if hex::encode(id_bytes) != ev.id {
        return false;
    }
    let (Ok(pk_bytes), Ok(sig_bytes)) = (hex::decode(&ev.pubkey), hex::decode(&ev.sig)) else {
        return false;
    };
    let Ok(vk) = VerifyingKey::from_bytes(&pk_bytes) else {
        return false;
    };
    let Ok(sig) = Signature::try_from(sig_bytes.as_slice()) else {
        return false;
    };
    vk.verify_prehash(&id_bytes, &sig).is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalingRole {
    Host,
    Client,
}

#[derive(Debug)]
pub enum SignalingEvent {
    RelayStatus { open: usize, total: usize },
    PeerReady { peer_session_id: String },
    Payload {
        peer_session_id: String,
        payload: SignalingPayload,
    },
}

struct SignalingInner {
    role: SignalingRole,
    session_id: String,
    room_tag: String,
    sub_id: String,
    signing_key: SigningKey,
    eph_ecdh: EphemeralEcdh,
    relays_total: usize,
    outbound_senders: Mutex<HashMap<usize, mpsc::UnboundedSender<Message>>>,
    seen_events: Mutex<HashSet<String>>,
    peer_eph_keys: Mutex<HashMap<String, String>>,
    closed: Mutex<bool>,
    close_notify: Notify,
    event_tx: mpsc::UnboundedSender<SignalingEvent>,
}

impl SignalingInner {
    async fn publish_value(&self, val: &Value) {
        if *self.closed.lock().await {
            return;
        }
        let now_sec = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let Ok(ev) = create_ephemeral_room_event(
            &self.signing_key,
            &self.room_tag,
            &val.to_string(),
            now_sec,
        ) else {
            return;
        };
        self.seen_events.lock().await.insert(ev.id.clone());
        let frame = Message::Text(json!(["EVENT", ev]).to_string());
        let senders = self.outbound_senders.lock().await;
        for tx in senders.values() {
            let _ = tx.send(frame.clone());
        }
    }

    async fn send_hello(&self) {
        let hello = UnencryptedHandshakeSignal::SigHello {
            v: 1,
            sender_session_id: self.session_id.clone(),
            eph_pub_spki_b64: self.eph_ecdh.pub_spki_b64.clone(),
            sender_role: "client".to_string(),
        };
        if let Ok(v) = serde_json::to_value(&hello) {
            self.publish_value(&v).await;
        }
    }

    async fn send_hello_ack(&self, target_session_id: &str) {
        let ack = UnencryptedHandshakeSignal::SigHelloAck {
            v: 1,
            sender_session_id: self.session_id.clone(),
            target_session_id: target_session_id.to_string(),
            eph_pub_spki_b64: self.eph_ecdh.pub_spki_b64.clone(),
            sender_role: "host".to_string(),
        };
        if let Ok(v) = serde_json::to_value(&ack) {
            self.publish_value(&v).await;
        }
    }

    async fn handle_relay_text(&self, raw: &str) {
        let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
            return;
        };
        let Some(arr) = parsed.as_array() else {
            return;
        };
        if arr.len() < 3 || arr[0].as_str() != Some("EVENT") {
            return;
        }
        let Ok(ev) = serde_json::from_value::<NostrEvent>(arr[2].clone()) else {
            return;
        };
        if ev.kind != NOSTR_EPHEMERAL_KIND {
            return;
        }
        {
            let mut seen = self.seen_events.lock().await;
            if seen.len() >= 4096 {
                seen.clear();
            }
            if !seen.insert(ev.id.clone()) {
                return;
            }
        }
        if !verify_nostr_event(&ev) {
            return;
        }

        let Ok(msg) = serde_json::from_str::<Value>(&ev.content) else {
            return;
        };
        let Some(sender_sid) = msg.get("senderSessionId").and_then(|v| v.as_str()) else {
            return;
        };
        if sender_sid == self.session_id {
            return;
        }

        if let Some(kind) = msg.get("kind").and_then(|v| v.as_str()) {
            if kind == "sig_hello" && self.role == SignalingRole::Host {
                if let Some(eph_pub) = msg.get("ephPubSpkiB64").and_then(|v| v.as_str()) {
                    let is_new = {
                        let mut keys = self.peer_eph_keys.lock().await;
                        keys.insert(sender_sid.to_string(), eph_pub.to_string()).is_none()
                    };
                    self.send_hello_ack(sender_sid).await;
                    if is_new {
                        let _ = self.event_tx.send(SignalingEvent::PeerReady {
                            peer_session_id: sender_sid.to_string(),
                        });
                    }
                }
                return;
            }
            if kind == "sig_hello_ack" && self.role == SignalingRole::Client {
                let target = msg.get("targetSessionId").and_then(|v| v.as_str());
                if target == Some(self.session_id.as_str()) {
                    if let Some(eph_pub) = msg.get("ephPubSpkiB64").and_then(|v| v.as_str()) {
                        let is_new = {
                            let mut keys = self.peer_eph_keys.lock().await;
                            keys.insert(sender_sid.to_string(), eph_pub.to_string()).is_none()
                        };
                        if is_new {
                            let _ = self.event_tx.send(SignalingEvent::PeerReady {
                                peer_session_id: sender_sid.to_string(),
                            });
                        }
                    }
                }
                return;
            }
        }

        if msg.get("ivB64").is_some() && msg.get("dataB64").is_some() {
            if let Ok(env) = serde_json::from_value::<EncryptedEnvelope>(msg) {
                if let Some(target) = &env.target_session_id {
                    if target != &self.session_id {
                        return;
                    }
                }
                if let Ok(payload) = self.eph_ecdh.decrypt_payload::<SignalingPayload>(&env) {
                    let _ = self.event_tx.send(SignalingEvent::Payload {
                        peer_session_id: env.sender_session_id,
                        payload,
                    });
                }
            }
        }
    }

    async fn report_status(&self) {
        let open = self.outbound_senders.lock().await.len();
        let _ = self.event_tx.send(SignalingEvent::RelayStatus {
            open,
            total: self.relays_total,
        });
    }
}

#[derive(Clone)]
pub struct NostrSignalingClient {
    inner: Arc<SignalingInner>,
}

impl NostrSignalingClient {
    pub fn start(
        role: SignalingRole,
        target_room_device_id: &str,
        relays: Vec<String>,
    ) -> Result<(Self, mpsc::UnboundedReceiver<SignalingEvent>), String> {
        let eph_ecdh = EphemeralEcdh::generate()?;
        let signing_key = SigningKey::random(&mut OsRng);
        let session_id = Uuid::new_v4().to_string();
        let sub_id = format!("dd_{}", &Uuid::new_v4().simple().to_string()[..8]);
        let room_tag = compute_room_tag(target_room_device_id);
        let (event_tx, event_rx) = mpsc::unbounded_channel();

        let inner = Arc::new(SignalingInner {
            role,
            session_id,
            room_tag,
            sub_id,
            signing_key,
            eph_ecdh,
            relays_total: relays.len(),
            outbound_senders: Mutex::new(HashMap::new()),
            seen_events: Mutex::new(HashSet::new()),
            peer_eph_keys: Mutex::new(HashMap::new()),
            closed: Mutex::new(false),
            close_notify: Notify::new(),
            event_tx,
        });

        for (idx, url) in relays.into_iter().enumerate() {
            let inner_c = inner.clone();
            tokio::spawn(async move {
                Self::run_relay_loop(inner_c, idx, url).await;
            });
        }

        if role == SignalingRole::Client {
            let inner_c = inner.clone();
            tokio::spawn(async move {
                // Wait briefly until at least one relay WebSocket is ready before first sig_hello
                for _ in 0..32 {
                    if *inner_c.closed.lock().await
                        || !inner_c.outbound_senders.lock().await.is_empty()
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(80)).await;
                }
                loop {
                    if *inner_c.closed.lock().await {
                        break;
                    }
                    if !inner_c.peer_eph_keys.lock().await.is_empty() {
                        break;
                    }
                    if !inner_c.outbound_senders.lock().await.is_empty() {
                        inner_c.send_hello().await;
                    }
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                }
            });
        }

        Ok((Self { inner }, event_rx))
    }

    async fn run_relay_loop(inner: Arc<SignalingInner>, idx: usize, url: String) {
        let mut attempt = 0u32;
        loop {
            if *inner.closed.lock().await {
                break;
            }

            let conn_res = tokio::select! {
                res = tokio::time::timeout(
                    Duration::from_secs(8),
                    tokio_tungstenite::connect_async(&url),
                ) => res,
                _ = inner.close_notify.notified() => break,
            };

            let Ok(Ok((ws_stream, _))) = conn_res else {
                inner.report_status().await;
                if *inner.closed.lock().await {
                    break;
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                    _ = inner.close_notify.notified() => break,
                }
                attempt = attempt.saturating_add(1);
                continue;
            };

            if *inner.closed.lock().await {
                break;
            }

            let (mut write, mut read) = ws_stream.split();
            let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();

            // Omit "since" for ephemeral kind 25950 so PC clock skew (>30s) never drops signaling
            let req = json!([
                "REQ",
                inner.sub_id,
                {
                    "kinds": [NOSTR_EPHEMERAL_KIND],
                    "#t": [inner.room_tag]
                }
            ])
            .to_string();
            let _ = out_tx.send(Message::Text(req));

            inner
                .outbound_senders
                .lock()
                .await
                .insert(idx, out_tx.clone());
            inner.report_status().await;

            if attempt > 0
                && inner.role == SignalingRole::Client
                && inner.peer_eph_keys.lock().await.is_empty()
            {
                inner.send_hello().await;
            }

            let write_task = tokio::spawn(async move {
                let mut ping_iv = tokio::time::interval(Duration::from_secs(25));
                ping_iv.tick().await;
                loop {
                    tokio::select! {
                        maybe_msg = out_rx.recv() => {
                            let Some(msg) = maybe_msg else {
                                break;
                            };
                            if write.send(msg).await.is_err() {
                                break;
                            }
                        }
                        _ = ping_iv.tick() => {
                            if write.send(Message::Ping(Vec::new())).await.is_err() {
                                break;
                            }
                        }
                    }
                }
                let _ = write.close().await;
            });

            loop {
                if *inner.closed.lock().await {
                    break;
                }
                let next_msg = tokio::select! {
                    res = tokio::time::timeout(Duration::from_secs(65), read.next()) => res,
                    _ = inner.close_notify.notified() => break,
                };
                let Ok(Some(msg_res)) = next_msg else {
                    break;
                };
                match msg_res {
                    Ok(Message::Text(txt)) => {
                        inner.handle_relay_text(&txt).await;
                    }
                    Ok(Message::Ping(payload)) => {
                        let _ = out_tx.send(Message::Pong(payload));
                    }
                    Ok(Message::Close(_)) | Err(_) => break,
                    _ => {}
                }
            }

            write_task.abort();
            inner.outbound_senders.lock().await.remove(&idx);
            inner.report_status().await;

            if *inner.closed.lock().await {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                _ = inner.close_notify.notified() => break,
            }
            attempt = attempt.saturating_add(1);
        }
    }

    pub async fn send_encrypted(&self, target_peer_session_id: &str, payload: &SignalingPayload) {
        let peer_pub = self
            .inner
            .peer_eph_keys
            .lock()
            .await
            .get(target_peer_session_id)
            .cloned();
        let Some(peer_pub) = peer_pub else {
            return;
        };
        if let Ok(env) = self.inner.eph_ecdh.encrypt_payload(
            &peer_pub,
            &self.inner.session_id,
            payload,
            Some(target_peer_session_id),
        ) {
            if let Ok(v) = serde_json::to_value(&env) {
                self.inner.publish_value(&v).await;
            }
        }
    }

    pub async fn close(&self) {
        *self.inner.closed.lock().await = true;
        let close_frame = Message::Text(json!(["CLOSE", self.inner.sub_id]).to_string());
        let mut senders = self.inner.outbound_senders.lock().await;
        for tx in senders.values() {
            let _ = tx.send(close_frame.clone());
        }
        senders.clear();
        drop(senders);
        self.inner.close_notify.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nostr_bip340_event_sign_and_verify() {
        let sk = SigningKey::random(&mut OsRng);
        let room = compute_room_tag("482910334");
        let ev = create_ephemeral_room_event(&sk, &room, r#"{"kind":"sig_hello"}"#, 1_733_000_000)
            .unwrap();
        assert_eq!(ev.kind, NOSTR_EPHEMERAL_KIND);
        assert!(verify_nostr_event(&ev));

        let mut bad = ev.clone();
        bad.content = r#"{"kind":"tampered"}"#.to_string();
        assert!(!verify_nostr_event(&bad));
    }

    #[tokio::test]
    async fn live_nostr_signaling_host_client_handshake() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let room_num: u32 = 100_000_000 + (rand::random::<u32>() % 899_999_999);
        let room_id = room_num.to_string();
        let relays: Vec<String> = crate::protocol::DEFAULT_RELAYS
            .iter()
            .map(|s| (*s).to_string())
            .collect();

        let (host_sig, mut host_rx) =
            NostrSignalingClient::start(SignalingRole::Host, &room_id, relays.clone()).unwrap();
        let (client_sig, mut client_rx) =
            NostrSignalingClient::start(SignalingRole::Client, &room_id, relays).unwrap();

        let res = tokio::time::timeout(Duration::from_secs(12), async {
            let mut host_peer: Option<String> = None;
            let mut client_peer: Option<String> = None;
            let mut got_offer = false;
            let mut got_answer = false;

            while !(got_offer && got_answer) {
                tokio::select! {
                    Some(ev) = host_rx.recv() => {
                        match ev {
                            SignalingEvent::PeerReady { peer_session_id } => {
                                host_peer = Some(peer_session_id);
                            }
                            SignalingEvent::Payload { peer_session_id, payload } => {
                                if let SignalingPayload::Offer { sdp } = payload {
                                    assert_eq!(sdp, "v=0-test-offer");
                                    got_offer = true;
                                    host_sig.send_encrypted(&peer_session_id, &SignalingPayload::Answer {
                                        sdp: "v=0-test-answer".to_string(),
                                    }).await;
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(ev) = client_rx.recv() => {
                        match ev {
                            SignalingEvent::PeerReady { peer_session_id } => {
                                client_peer = Some(peer_session_id.clone());
                                client_sig.send_encrypted(&peer_session_id, &SignalingPayload::Offer {
                                    sdp: "v=0-test-offer".to_string(),
                                }).await;
                            }
                            SignalingEvent::Payload { payload, .. } => {
                                if let SignalingPayload::Answer { sdp } = payload {
                                    assert_eq!(sdp, "v=0-test-answer");
                                    got_answer = true;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            assert!(host_peer.is_some());
            assert!(client_peer.is_some());
        })
        .await;

        host_sig.close().await;
        client_sig.close().await;
        assert!(res.is_ok(), "Live Nostr signaling handshake timed out");
    }
}
