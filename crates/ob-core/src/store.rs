//! Local-first store: agents, messages, FIFO queues — JSON files with
//! atomic-rename writes (openbot: sqlite + atomic-json-file; JSON here keeps
//! the daemon dependency-free and inspectable, on-disk schema documented in
//! docs/state.md). Crash-safe: a queued message is persisted *before* the
//! turn starts, so a restart resumes the FIFO queue.

use crate::protocol::{Agent, ChatMessage};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StoreState {
    pub agents: Vec<Agent>,
    pub messages: Vec<ChatMessage>,
    /// agent_id -> FIFO queue of pending user message ids
    pub queues: std::collections::HashMap<String, Vec<String>>,
    pub tokens_sha256: Vec<String>,
}

pub struct Store {
    path: PathBuf,
    state: Mutex<StoreState>,
}

impl Store {
    pub fn open() -> anyhow::Result<Self> {
        let path = crate::data_dir().join("state.json");
        let state = match std::fs::read_to_string(&path) {
            Ok(s) => match serde_json::from_str(&s) {
                Ok(v) => v,
                Err(e) => {
                    // Never silently wipe: quarantine the corrupt file for inspection.
                    let q = path.with_extension(format!("json.corrupt-{}", chrono::Utc::now().timestamp()));
                    let _ = std::fs::rename(&path, &q);
                    eprintln!("openbot-alt: state.json is corrupt ({e}); quarantined to {} — starting with empty state", q.display());
                    StoreState::default()
                }
            },
            Err(_) => StoreState::default(),
        };
        Ok(Self { path, state: Mutex::new(state) })
    }
    fn save_locked(&self, st: &StoreState) -> anyhow::Result<()> {
        if let Some(d) = self.path.parent() { std::fs::create_dir_all(d)?; }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(st)?)?;
        // fsync file before rename, then fsync the directory so the rename
        // itself is durable (crash-safety for queued messages).
        if let Ok(f) = std::fs::File::open(&tmp) { let _ = f.sync_all(); }
        std::fs::rename(&tmp, &self.path)?;
        #[cfg(unix)]
        if let Some(d) = self.path.parent() { if let Ok(dir) = std::fs::File::open(d) { let _ = dir.sync_all(); } }
        Ok(())
    }
    pub fn agents(&self) -> Vec<Agent> { self.state.lock().unwrap().agents.clone() }
    pub fn agent(&self, id: &str) -> Option<Agent> { self.state.lock().unwrap().agents.iter().find(|a| a.id == id).cloned() }
    pub fn put_agent(&self, a: Agent) -> anyhow::Result<()> {
        let mut st = self.state.lock().unwrap();
        if let Some(ex) = st.agents.iter_mut().find(|x| x.id == a.id) { *ex = a; } else { st.agents.push(a); }
        self.save_locked(&st)
    }
    pub fn messages(&self, agent_id: &str, limit: usize) -> Vec<ChatMessage> {
        let st = self.state.lock().unwrap();
        let mut v: Vec<ChatMessage> = st.messages.iter().filter(|m| m.agent_id == agent_id).cloned().collect();
        v.sort_by_key(|m| m.ts);
        if v.len() > limit { v = v[v.len() - limit..].to_vec(); }
        v
    }
    pub fn put_message(&self, m: ChatMessage) -> anyhow::Result<()> {
        let mut st = self.state.lock().unwrap();
        if let Some(ex) = st.messages.iter_mut().find(|x| x.id == m.id) { *ex = m; } else { st.messages.push(m); }
        // Bound growth: keep the newest 5000 messages per agent (history reads
        // only ever surface the latest 200 anyway).
        let aid = st.messages.last().map(|x| x.agent_id.clone()).unwrap_or_default();
        let idx: Vec<usize> = st.messages.iter().enumerate().filter(|(_, x)| x.agent_id == aid).map(|(i, _)| i).collect();
        if idx.len() > 5000 {
            let drop_n = idx.len() - 5000;
            let drop_ids: std::collections::HashSet<String> = idx[..drop_n].iter().map(|&i| st.messages[i].id.clone()).collect();
            st.messages.retain(|x| x.agent_id != aid || !drop_ids.contains(&x.id));
        }
        self.save_locked(&st)
    }
    /// Crash recovery: messages left `running` by a dead process go back to
    /// `pending` so startup resume can re-enqueue them.
    pub fn recover_pending(&self) -> anyhow::Result<usize> {
        let mut st = self.state.lock().unwrap();
        let mut n = 0;
        for m in st.messages.iter_mut() {
            if m.status == "running" { m.status = "pending".into(); n += 1; }
        }
        if n > 0 { self.save_locked(&st)?; }
        Ok(n)
    }
    pub fn queue_ids(&self, agent_id: &str) -> Vec<String> {
        self.state.lock().unwrap().queues.get(agent_id).cloned().unwrap_or_default()
    }
    /// Remove an agent plus all of its messages and queue entries.
    pub fn remove_agent(&self, agent_id: &str) -> anyhow::Result<bool> {
        let mut st = self.state.lock().unwrap();
        let before = st.agents.len();
        st.agents.retain(|a| a.id != agent_id);
        st.messages.retain(|m| m.agent_id != agent_id);
        st.queues.remove(agent_id);
        let removed = st.agents.len() != before;
        if removed { self.save_locked(&st)?; }
        Ok(removed)
    }
    /// Remove one message (and drop it from the agent's pending queue if queued).
    pub fn remove_message(&self, message_id: &str) -> anyhow::Result<bool> {
        let mut st = self.state.lock().unwrap();
        let before = st.messages.len();
        st.messages.retain(|m| m.id != message_id);
        for q in st.queues.values_mut() { q.retain(|id| id != message_id); }
        let removed = st.messages.len() != before;
        if removed { self.save_locked(&st)?; }
        Ok(removed)
    }
    pub fn message(&self, message_id: &str) -> Option<ChatMessage> {
        self.state.lock().unwrap().messages.iter().find(|m| m.id == message_id).cloned()
    }
    pub fn enqueue(&self, agent_id: &str, message_id: &str) -> anyhow::Result<()> {
        let mut st = self.state.lock().unwrap();
        st.queues.entry(agent_id.into()).or_default().push(message_id.into());
        self.save_locked(&st)
    }
    /// Pop next pending user message id (FIFO). Caller marks it running.
    pub fn dequeue(&self, agent_id: &str) -> Option<String> {
        let mut st = self.state.lock().unwrap();
        let q = st.queues.get_mut(agent_id)?;
        if q.is_empty() { return None; }
        let id = q.remove(0);
        let _ = self.save_locked(&st);
        Some(id)
    }
    pub fn queue_len(&self, agent_id: &str) -> usize {
        self.state.lock().unwrap().queues.get(agent_id).map(|q| q.len()).unwrap_or(0)
    }
    pub fn cancel_queued(&self, agent_id: &str) -> anyhow::Result<usize> {
        let mut st = self.state.lock().unwrap();
        let cancelled_ids: Vec<String> = st.queues.get(agent_id).cloned().unwrap_or_default();
        let n = cancelled_ids.len();
        // Mark cancelled so they don't linger as `pending` in history/notch
        // or resurrect after a restart.
        for m in st.messages.iter_mut() {
            if cancelled_ids.contains(&m.id) && m.status == "pending" { m.status = "cancelled".into(); }
        }
        if let Some(q) = st.queues.get_mut(agent_id) { q.clear(); }
        self.save_locked(&st)?;
        Ok(n)
    }
    pub fn pause_queue(&self, _agent_id: &str) -> anyhow::Result<()> { Ok(()) } // pause/resume gate lives in orchestrator
    pub fn token_hashes(&self) -> Vec<String> { self.state.lock().unwrap().tokens_sha256.clone() }
    pub fn add_token_hash(&self, h: String) -> anyhow::Result<()> {
        let mut st = self.state.lock().unwrap();
        if !st.tokens_sha256.contains(&h) { st.tokens_sha256.push(h); }
        self.save_locked(&st)
    }
    pub fn pending_messages(&self) -> Vec<ChatMessage> {
        let st = self.state.lock().unwrap();
        st.messages.iter().filter(|m| m.status == "pending").cloned().collect()
    }
}

pub fn sha256_hex(s: &str) -> String {
    sha256_hex_bytes(s.as_bytes())
}
pub fn sha256_hex_bytes(bytes: &[u8]) -> String {
    // Small self-contained SHA-256 (no extra dep) for pairing-token storage.
    use sha2_impl::Sha256;
    let mut h = Sha256::new();
    h.update(bytes);
    hex(&h.finish())
}
fn hex(bytes: &[u8]) -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() }

mod sha2_impl {
    //! Minimal SHA-256 (public-domain style implementation).
    pub struct Sha256 { state: [u32; 8], buf: Vec<u8>, len: u64 }
    const K: [u32; 64] = [
        0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
        0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
        0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
        0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
        0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
        0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
        0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
        0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2];
    impl Sha256 {
        pub fn new() -> Self { Self { state: [0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19], buf: Vec::new(), len: 0 } }
        pub fn update(&mut self, mut data: &[u8]) {
            self.len += data.len() as u64;
            if !self.buf.is_empty() {
                let need = 64 - self.buf.len();
                let take = need.min(data.len());
                self.buf.extend_from_slice(&data[..take]); data = &data[take..];
                if self.buf.len() == 64 { let b = std::mem::take(&mut self.buf); self.compress(&b); }
            }
            while data.len() >= 64 { self.compress(&data[..64]); data = &data[64..]; }
            self.buf.extend_from_slice(data);
        }
        pub fn finish(mut self) -> Vec<u8> {
            let bitlen = self.len * 8;
            self.update(&[0x80]);
            while self.buf.len() != 56 { self.update(&[0]); }
            // append length without recursing through update's len accounting:
            // buf currently holds <64 bytes; push 8 length bytes manually via a temp state trick:
            let mut tail = self.buf.clone();
            tail.extend_from_slice(&bitlen.to_be_bytes());
            // process in 64-byte blocks from tail (buf was flushed except final partial)
            let mut i = 0;
            while i + 64 <= tail.len() { self.compress(&tail[i..i + 64]); i += 64; }
            if i < tail.len() { let mut last = vec![0u8; 64]; last[..tail.len() - i].copy_from_slice(&tail[i..]); self.compress(&last); }
            let mut out = Vec::new();
            for s in self.state { out.extend_from_slice(&s.to_be_bytes()); }
            out
        }
        fn compress(&mut self, block: &[u8]) {
            let mut w = [0u32; 64];
            for i in 0..16 { w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]); }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
            }
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ ((!e) & g);
                let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let t2 = s0.wrapping_add(maj);
                h = g; g = f; f = e; e = d.wrapping_add(t1); d = c; c = b; b = a; a = t1.wrapping_add(t2);
            }
            for (s, v) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) { *s = s.wrapping_add(v); }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sha256_known_vector() {
        assert_eq!(super::sha256_hex("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(super::sha256_hex(""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }
}
