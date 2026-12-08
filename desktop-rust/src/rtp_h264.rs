use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use bytes::Bytes;

const MAX_REORDER_WAIT: Duration = Duration::from_millis(130);
const MAX_REORDER_PACKETS: usize = 512;
const ANNEX_B_START_CODE: &[u8] = &[0, 0, 0, 1];

#[derive(Debug, Clone)]
pub struct RtpVideoPacket {
    pub seq: u16,
    pub timestamp: u32,
    pub marker: bool,
    pub payload: Bytes,
}

#[derive(Debug, Default)]
pub struct ReassembleOutput {
    pub frames: Vec<Vec<u8>>,
    pub request_pli: bool,
}

#[derive(Debug)]
struct BufferedPacket {
    pkt: RtpVideoPacket,
    arrived_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GapOutcome {
    Clean,
    PacketGap,
}

/// Strict RFC 6184 H.264 RTP reorder buffer & keyframe-gated Access Unit assembler.
///
/// Reorders out-of-order LAN/Wi-Fi/WAN packets (including NACK retransmissions up to 130ms),
/// discards stale/duplicate sequence numbers, aborts broken FU-A chains instead of
/// feeding smeared frames into the decoder, and automatically requests RTCP PLI until
/// a clean IDR keyframe arrives.
pub struct H264RtpReassembler {
    base_seq: Option<u64>,
    last_raw_seq: u16,
    next_expected_ext_seq: u64,
    reorder_buf: BTreeMap<u64, BufferedPacket>,

    // Active FU-A assembly state
    fua_buf: Option<Vec<u8>>,
    fua_expected_ext_seq: Option<u64>,

    // Active Access Unit state
    au_buf: Vec<u8>,
    au_ts: Option<u32>,
    au_corrupted: bool,

    // Parameter sets (SPS=7, PPS=8) cached to guarantee every IDR decodes cleanly
    last_sps: Option<Vec<u8>>,
    last_pps: Option<Vec<u8>>,

    // True until an intact, uncorrupted IDR keyframe is emitted
    awaiting_keyframe: bool,
}

impl Default for H264RtpReassembler {
    fn default() -> Self {
        Self::new()
    }
}

impl H264RtpReassembler {
    pub fn new() -> Self {
        Self {
            base_seq: None,
            last_raw_seq: 0,
            next_expected_ext_seq: 0,
            reorder_buf: BTreeMap::new(),
            fua_buf: None,
            fua_expected_ext_seq: None,
            au_buf: Vec::with_capacity(64 * 1024),
            au_ts: None,
            au_corrupted: false,
            last_sps: None,
            last_pps: None,
            awaiting_keyframe: true,
        }
    }

    /// Marks decoder failure / consumer overflow and suppresses P-frames until next clean IDR.
    pub fn mark_decoder_error(&mut self) {
        self.awaiting_keyframe = true;
        self.clear_active_au(true);
    }

    pub fn is_awaiting_keyframe(&self) -> bool {
        self.awaiting_keyframe
    }

    pub fn push_packet(&mut self, pkt: RtpVideoPacket, now: Instant) -> ReassembleOutput {
        let mut out = ReassembleOutput::default();
        if pkt.payload.is_empty() {
            return out;
        }

        let ext_seq = self.extend_seq(pkt.seq);
        if self.base_seq.is_none() {
            self.base_seq = Some(ext_seq);
            self.next_expected_ext_seq = ext_seq;
        }

        // Ignore duplicate or late stale packets that have already passed the reorder frontier
        if ext_seq < self.next_expected_ext_seq || self.reorder_buf.contains_key(&ext_seq) {
            return out;
        }

        self.reorder_buf.insert(
            ext_seq,
            BufferedPacket {
                pkt,
                arrived_at: now,
            },
        );

        self.drain_ready(now, &mut out);
        out
    }

    pub fn poll_timeouts(&mut self, now: Instant) -> ReassembleOutput {
        let mut out = ReassembleOutput::default();
        self.drain_ready(now, &mut out);
        out
    }

    fn extend_seq(&mut self, seq: u16) -> u64 {
        match self.base_seq {
            None => {
                self.last_raw_seq = seq;
                seq as u64
            }
            Some(_) => {
                // Compute signed delta relative to next_expected_ext_seq low 16 bits
                let expected_low = (self.next_expected_ext_seq & 0xFFFF) as u16;
                let delta = seq.wrapping_sub(expected_low) as i16 as i64;
                let ext = (self.next_expected_ext_seq as i64 + delta).max(0) as u64;
                self.last_raw_seq = seq;
                ext
            }
        }
    }

    fn drain_ready(&mut self, now: Instant, out: &mut ReassembleOutput) {
        loop {
            if let Some(item) = self.reorder_buf.remove(&self.next_expected_ext_seq) {
                let seq = self.next_expected_ext_seq;
                self.next_expected_ext_seq += 1;
                self.consume_in_order(seq, item.pkt, GapOutcome::Clean, out);
                continue;
            }

            let Some((&head_seq, head_item)) = self.reorder_buf.first_key_value() else {
                break;
            };

            let aged_out = now.saturating_duration_since(head_item.arrived_at) >= MAX_REORDER_WAIT;
            let overflowed = self.reorder_buf.len() > MAX_REORDER_PACKETS;
            if !aged_out && !overflowed {
                break;
            }

            // A genuine gap timed out -> advance past missing packet(s) and gate until clean IDR
            self.next_expected_ext_seq = head_seq;
            if let Some(item) = self.reorder_buf.remove(&head_seq) {
                self.next_expected_ext_seq += 1;
                self.consume_in_order(head_seq, item.pkt, GapOutcome::PacketGap, out);
            }
        }
    }

    fn clear_active_au(&mut self, corrupted: bool) {
        self.fua_buf = None;
        self.fua_expected_ext_seq = None;
        self.au_buf.clear();
        self.au_ts = None;
        self.au_corrupted = corrupted;
    }

    fn consume_in_order(
        &mut self,
        ext_seq: u64,
        pkt: RtpVideoPacket,
        gap: GapOutcome,
        out: &mut ReassembleOutput,
    ) {
        if gap == GapOutcome::PacketGap {
            self.au_corrupted = true;
            self.fua_buf = None;
            self.fua_expected_ext_seq = None;
            self.awaiting_keyframe = true;
            out.request_pli = true;
        }

        if let Some(cur_ts) = self.au_ts {
            if cur_ts != pkt.timestamp {
                // Flush previous Access Unit cleanly before starting the new timestamp
                self.flush_au(out);
            }
        }
        self.au_ts = Some(pkt.timestamp);

        if let Err(()) = self.depacketize_rfc6184(ext_seq, &pkt.payload) {
            self.au_corrupted = true;
            self.awaiting_keyframe = true;
            out.request_pli = true;
        }

        if pkt.marker {
            self.flush_au(out);
        }
    }

    fn depacketize_rfc6184(&mut self, ext_seq: u64, packet: &[u8]) -> Result<(), ()> {
        if packet.is_empty() {
            return Err(());
        }
        let b0 = packet[0];
        let nalu_type = b0 & 0x1F;

        match nalu_type {
            1..=23 => {
                // Non-FU-A packet terminates any dangling incomplete FU-A fragment
                if self.fua_buf.is_some() {
                    self.fua_buf = None;
                    self.fua_expected_ext_seq = None;
                    self.au_corrupted = true;
                    return Err(());
                }
                self.append_nalu(packet);
                Ok(())
            }
            24 => {
                // STAP-A aggregate NALUs
                if self.fua_buf.is_some() {
                    self.fua_buf = None;
                    self.fua_expected_ext_seq = None;
                    self.au_corrupted = true;
                    return Err(());
                }
                let mut offset = 1usize;
                if offset >= packet.len() {
                    return Err(());
                }
                while offset + 2 <= packet.len() {
                    let size = ((packet[offset] as usize) << 8) | (packet[offset + 1] as usize);
                    offset += 2;
                    if size == 0 || offset + size > packet.len() {
                        return Err(());
                    }
                    self.append_nalu(&packet[offset..offset + size]);
                    offset += size;
                }
                if offset != packet.len() {
                    return Err(());
                }
                Ok(())
            }
            28 => {
                // FU-A fragmented NALU
                if packet.len() < 2 {
                    return Err(());
                }
                let fu_header = packet[1];
                let is_start = (fu_header & 0x80) != 0;
                let is_end = (fu_header & 0x40) != 0;
                let frag_nalu_type = fu_header & 0x1F;
                let nri = b0 & 0x60;

                if is_start {
                    if self.fua_buf.is_some() {
                        // Previous FU-A never finished -> mark AU corrupted
                        self.au_corrupted = true;
                    }
                    let mut buf = Vec::with_capacity(packet.len() + 256);
                    buf.push(nri | frag_nalu_type);
                    buf.extend_from_slice(&packet[2..]);
                    self.fua_buf = Some(buf);
                    self.fua_expected_ext_seq = Some(ext_seq + 1);
                    if is_end {
                        let complete = self.fua_buf.take().unwrap_or_default();
                        self.fua_expected_ext_seq = None;
                        self.append_nalu(&complete);
                    }
                    Ok(())
                } else {
                    if self.fua_expected_ext_seq != Some(ext_seq) {
                        // Missing FU-A start or mid-NALU gap -> abort fragment!
                        self.fua_buf = None;
                        self.fua_expected_ext_seq = None;
                        return Err(());
                    }
                    let Some(buf) = &mut self.fua_buf else {
                        self.fua_expected_ext_seq = None;
                        return Err(());
                    };
                    buf.extend_from_slice(&packet[2..]);
                    if is_end {
                        let complete = self.fua_buf.take().unwrap_or_default();
                        self.fua_expected_ext_seq = None;
                        self.append_nalu(&complete);
                    } else {
                        self.fua_expected_ext_seq = Some(ext_seq + 1);
                    }
                    Ok(())
                }
            }
            _ => Err(()),
        }
    }

    fn append_nalu(&mut self, nalu: &[u8]) {
        if nalu.is_empty() {
            return;
        }
        let nalu_type = nalu[0] & 0x1F;
        if nalu_type == 7 {
            self.last_sps = Some(nalu.to_vec());
        } else if nalu_type == 8 {
            self.last_pps = Some(nalu.to_vec());
        }
        self.au_buf.extend_from_slice(ANNEX_B_START_CODE);
        self.au_buf.extend_from_slice(nalu);
    }

    fn flush_au(&mut self, out: &mut ReassembleOutput) {
        if self.fua_buf.is_some() {
            // Interrupted FU-A fragment at frame boundary -> corrupted frame!
            self.fua_buf = None;
            self.fua_expected_ext_seq = None;
            self.au_corrupted = true;
        }

        if self.au_corrupted || self.au_buf.is_empty() {
            self.awaiting_keyframe = true;
            if self.au_corrupted {
                out.request_pli = true;
            }
            self.au_buf.clear();
            self.au_ts = None;
            self.au_corrupted = false;
            return;
        }

        let (has_idr, has_sps, has_pps, has_slice) = inspect_annex_b(&self.au_buf);

        if has_idr {
            let mut frame = Vec::with_capacity(self.au_buf.len() + 128);
            if !has_sps {
                if let Some(sps) = &self.last_sps {
                    frame.extend_from_slice(ANNEX_B_START_CODE);
                    frame.extend_from_slice(sps);
                }
            }
            if !has_pps {
                if let Some(pps) = &self.last_pps {
                    frame.extend_from_slice(ANNEX_B_START_CODE);
                    frame.extend_from_slice(pps);
                }
            }
            frame.extend_from_slice(&self.au_buf);
            self.awaiting_keyframe = false;
            out.frames.push(frame);
        } else if !self.awaiting_keyframe && has_slice {
            out.frames.push(std::mem::take(&mut self.au_buf));
        }

        self.au_buf.clear();
        self.au_ts = None;
        self.au_corrupted = false;
    }
}

fn inspect_annex_b(annex_b: &[u8]) -> (bool, bool, bool, bool) {
    let mut has_idr = false;
    let mut has_sps = false;
    let mut has_pps = false;
    let mut has_slice = false;
    let mut i = 0usize;
    while i + 4 < annex_b.len() {
        if annex_b[i] == 0 && annex_b[i + 1] == 0 && annex_b[i + 2] == 0 && annex_b[i + 3] == 1 {
            let nal_idx = i + 4;
            if nal_idx < annex_b.len() {
                match annex_b[nal_idx] & 0x1F {
                    5 => {
                        has_idr = true;
                        has_slice = true;
                    }
                    1 => has_slice = true,
                    7 => has_sps = true,
                    8 => has_pps = true,
                    _ => {}
                }
            }
            i = nal_idx + 1;
        } else {
            i += 1;
        }
    }
    (has_idr, has_sps, has_pps, has_slice)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stap_a(nals: &[&[u8]]) -> Bytes {
        let mut out = vec![24u8];
        for n in nals {
            out.extend_from_slice(&(n.len() as u16).to_be_bytes());
            out.extend_from_slice(n);
        }
        Bytes::from(out)
    }

    fn fua(nri: u8, nal_type: u8, start: bool, end: bool, body: &[u8]) -> Bytes {
        let b0 = (nri & 0x60) | 28;
        let b1 = (if start { 0x80 } else { 0 }) | (if end { 0x40 } else { 0 }) | (nal_type & 0x1F);
        let mut out = vec![b0, b1];
        out.extend_from_slice(body);
        Bytes::from(out)
    }

    #[test]
    fn assembles_stap_a_and_fua_with_sps_pps_prepend() {
        let mut r = H264RtpReassembler::new();
        let t0 = Instant::now();

        // Initial P-frame before any keyframe must be dropped cleanly
        let o0 = r.push_packet(
            RtpVideoPacket {
                seq: 1,
                timestamp: 1000,
                marker: true,
                payload: Bytes::from_static(&[0x41, 0x9a, 0x11]),
            },
            t0,
        );
        assert!(o0.frames.is_empty());

        // STAP-A SPS+PPS then FU-A IDR
        let o1 = r.push_packet(
            RtpVideoPacket {
                seq: 2,
                timestamp: 2000,
                marker: false,
                payload: stap_a(&[&[0x67, 0x42, 0xe0, 0x1f], &[0x68, 0xce, 0x3c, 0x80]]),
            },
            t0,
        );
        assert!(o1.frames.is_empty());

        let o2 = r.push_packet(
            RtpVideoPacket {
                seq: 3,
                timestamp: 2000,
                marker: false,
                payload: fua(0x60, 5, true, false, &[0xaa, 0xbb]),
            },
            t0,
        );
        assert!(o2.frames.is_empty());

        let o3 = r.push_packet(
            RtpVideoPacket {
                seq: 4,
                timestamp: 2000,
                marker: true,
                payload: fua(0x60, 5, false, true, &[0xcc, 0xdd]),
            },
            t0,
        );
        assert!(!o3.request_pli);
        assert_eq!(o3.frames.len(), 1);
        let (has_idr, has_sps, has_pps, _) = inspect_annex_b(&o3.frames[0]);
        assert!(has_idr && has_sps && has_pps);

        // Next IDR without inline SPS/PPS gets cached SPS/PPS automatically
        let o4 = r.push_packet(
            RtpVideoPacket {
                seq: 5,
                timestamp: 3000,
                marker: true,
                payload: Bytes::from_static(&[0x65, 0x88, 0x84]),
            },
            t0,
        );
        assert_eq!(o4.frames.len(), 1);
        let (has_idr2, has_sps2, has_pps2, _) = inspect_annex_b(&o4.frames[0]);
        assert!(has_idr2 && has_sps2 && has_pps2);
    }

    #[test]
    fn reorders_out_of_order_packets_without_pli() {
        let mut r = H264RtpReassembler::new();
        let t0 = Instant::now();

        // Prime keyframe
        let o0 = r.push_packet(
            RtpVideoPacket {
                seq: 10,
                timestamp: 1000,
                marker: true,
                payload: stap_a(&[&[0x67, 0x42], &[0x68, 0xce], &[0x65, 0x88]]),
            },
            t0,
        );
        assert_eq!(o0.frames.len(), 1);

        // Send seq 12 (end of FU-A P-frame) BEFORE seq 11 (start of FU-A P-frame)
        let o1 = r.push_packet(
            RtpVideoPacket {
                seq: 12,
                timestamp: 2000,
                marker: true,
                payload: fua(0x40, 1, false, true, &[0x22, 0x33]),
            },
            t0,
        );
        assert!(o1.frames.is_empty());
        assert!(!o1.request_pli);

        let o2 = r.push_packet(
            RtpVideoPacket {
                seq: 11,
                timestamp: 2000,
                marker: false,
                payload: fua(0x40, 1, true, false, &[0x11]),
            },
            t0 + Duration::from_millis(8),
        );
        assert!(!o2.request_pli);
        assert_eq!(o2.frames.len(), 1);
        assert_eq!(o2.frames[0], vec![0, 0, 0, 1, 0x41, 0x11, 0x22, 0x33]);
    }

    #[test]
    fn ignores_duplicate_and_stale_retransmissions() {
        let mut r = H264RtpReassembler::new();
        let t0 = Instant::now();

        let _ = r.push_packet(
            RtpVideoPacket {
                seq: 50,
                timestamp: 1000,
                marker: true,
                payload: Bytes::from_static(&[0x65, 0x88]),
            },
            t0,
        );
        let o1 = r.push_packet(
            RtpVideoPacket {
                seq: 51,
                timestamp: 2000,
                marker: true,
                payload: Bytes::from_static(&[0x41, 0x10]),
            },
            t0,
        );
        assert_eq!(o1.frames.len(), 1);

        // Duplicate seq 51 and older seq 50 must be ignored cleanly
        let dup = r.push_packet(
            RtpVideoPacket {
                seq: 51,
                timestamp: 2000,
                marker: true,
                payload: Bytes::from_static(&[0x41, 0x10]),
            },
            t0,
        );
        assert!(dup.frames.is_empty());
        assert!(!dup.request_pli);
    }

    #[test]
    fn missing_packet_triggers_pli_and_drops_pframes_until_idr() {
        let mut r = H264RtpReassembler::new();
        let t0 = Instant::now();

        let _ = r.push_packet(
            RtpVideoPacket {
                seq: 100,
                timestamp: 1000,
                marker: true,
                payload: Bytes::from_static(&[0x65, 0x88]),
            },
            t0,
        );

        // Packet 101 lost; 102 arrives at t0
        let o1 = r.push_packet(
            RtpVideoPacket {
                seq: 102,
                timestamp: 2000,
                marker: true,
                payload: fua(0x40, 1, false, true, &[0x99]),
            },
            t0,
        );
        assert!(o1.frames.is_empty());

        // Advance past MAX_REORDER_WAIT (130ms)
        let o_gap = r.poll_timeouts(t0 + Duration::from_millis(145));
        assert!(o_gap.request_pli);
        assert!(o_gap.frames.is_empty());

        // Subsequent P-frame MUST be suppressed instead of decoded as smeared garbage
        let o_p = r.push_packet(
            RtpVideoPacket {
                seq: 103,
                timestamp: 3000,
                marker: true,
                payload: Bytes::from_static(&[0x41, 0xab]),
            },
            t0 + Duration::from_millis(150),
        );
        assert!(o_p.frames.is_empty());

        // Clean IDR restores decoding immediately
        let o_idr = r.push_packet(
            RtpVideoPacket {
                seq: 104,
                timestamp: 4000,
                marker: true,
                payload: Bytes::from_static(&[0x65, 0x99]),
            },
            t0 + Duration::from_millis(160),
        );
        assert_eq!(o_idr.frames.len(), 1);
    }

    #[test]
    fn recovers_wan_nack_retransmission_at_85ms_without_pli() {
        let mut r = H264RtpReassembler::new();
        let t0 = Instant::now();

        let _ = r.push_packet(
            RtpVideoPacket {
                seq: 200,
                timestamp: 1000,
                marker: true,
                payload: stap_a(&[&[0x67, 0x42], &[0x68, 0xce], &[0x65, 0x88]]),
            },
            t0,
        );

        // seq 201 lost initially; seq 202 arrives at t0
        let o1 = r.push_packet(
            RtpVideoPacket {
                seq: 202,
                timestamp: 2000,
                marker: true,
                payload: fua(0x40, 1, false, true, &[0xbb, 0xcc]),
            },
            t0,
        );
        assert!(o1.frames.is_empty());
        assert!(!o1.request_pli);

        // At 60ms (typical WAN RTT), timeout must NOT abort the GOP
        let o_mid = r.poll_timeouts(t0 + Duration::from_millis(60));
        assert!(!o_mid.request_pli);
        assert!(o_mid.frames.is_empty());

        // NACK retransmission of seq 201 arrives at 85ms -> clean frame with zero PLI
        let o_rec = r.push_packet(
            RtpVideoPacket {
                seq: 201,
                timestamp: 2000,
                marker: false,
                payload: fua(0x40, 1, true, false, &[0xaa]),
            },
            t0 + Duration::from_millis(85),
        );
        assert!(!o_rec.request_pli);
        assert_eq!(o_rec.frames.len(), 1);
        assert_eq!(o_rec.frames[0], vec![0, 0, 0, 1, 0x41, 0xaa, 0xbb, 0xcc]);
    }

    #[test]
    fn handles_u16_sequence_wraparound() {
        let mut r = H264RtpReassembler::new();
        let t0 = Instant::now();

        let o0 = r.push_packet(
            RtpVideoPacket {
                seq: 65534,
                timestamp: 1000,
                marker: true,
                payload: Bytes::from_static(&[0x65, 0x88]),
            },
            t0,
        );
        assert_eq!(o0.frames.len(), 1);

        // Out-of-order across 65535 -> 0 -> 1 boundary
        let _ = r.push_packet(
            RtpVideoPacket {
                seq: 1,
                timestamp: 3000,
                marker: true,
                payload: Bytes::from_static(&[0x41, 0x02]),
            },
            t0,
        );
        let _ = r.push_packet(
            RtpVideoPacket {
                seq: 0,
                timestamp: 2000,
                marker: true,
                payload: Bytes::from_static(&[0x41, 0x01]),
            },
            t0,
        );
        let o_wrap = r.push_packet(
            RtpVideoPacket {
                seq: 65535,
                timestamp: 1500,
                marker: true,
                payload: Bytes::from_static(&[0x41, 0x00]),
            },
            t0,
        );
        assert!(!o_wrap.request_pli);
        assert_eq!(o_wrap.frames.len(), 3);
    }

    #[test]
    fn reorders_large_120_packet_idr_burst_without_overflow() {
        let mut r = H264RtpReassembler::new();
        let t0 = Instant::now();

        let o_sps = r.push_packet(
            RtpVideoPacket {
                seq: 99,
                timestamp: 5000,
                marker: false,
                payload: stap_a(&[&[0x67, 0x42, 0xe0, 0x1f], &[0x68, 0xce, 0x3c, 0x80]]),
            },
            t0,
        );
        assert!(o_sps.frames.is_empty());

        let o_start = r.push_packet(
            RtpVideoPacket {
                seq: 100,
                timestamp: 5000,
                marker: false,
                payload: fua(0x60, 5, true, false, &[0x10; 1200]),
            },
            t0,
        );
        assert!(!o_start.request_pli);

        // seq 101 is delayed over Wi-Fi while seq 102..=219 arrive immediately in a burst
        for seq in 102u16..=219 {
            let is_end = seq == 219;
            let o = r.push_packet(
                RtpVideoPacket {
                    seq,
                    timestamp: 5000,
                    marker: is_end,
                    payload: fua(0x60, 5, false, is_end, &[0x20; 1200]),
                },
                t0 + Duration::from_millis(2),
            );
            assert!(!o.request_pli, "120-packet IDR burst must not overflow");
            assert!(o.frames.is_empty());
        }

        // seq 101 arrives 30ms later via NACK / Wi-Fi jitter recovery
        let o_recovered = r.push_packet(
            RtpVideoPacket {
                seq: 101,
                timestamp: 5000,
                marker: false,
                payload: fua(0x60, 5, false, false, &[0x15; 1200]),
            },
            t0 + Duration::from_millis(30),
        );
        assert!(!o_recovered.request_pli);
        assert_eq!(o_recovered.frames.len(), 1);
        let (has_idr, has_sps, has_pps, _) = inspect_annex_b(&o_recovered.frames[0]);
        assert!(has_idr && has_sps && has_pps);
    }
}
