//! A read-only UARP controller. No asset can originate here and the IPC caller
//! cannot supply an endpoint, asset ID, byte range or packet.
use super::mtic;
use ntpods_ipc::BatteryHealth;
use std::collections::BTreeMap;

const QUERY: &[u8] = &[0xbc, 9, 0x63, 0, 0x20, 0, 0, 0, 1];
const MODEL: &[u8] = &[0xbc, 9, 0x63, 0, 0x21, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 5];
const CHUNK: usize = 448;
const HEADER: [u8; 6] = [4, 0, 4, 0, 0x4f, 0];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Sync,
    Protocol,
    Model,
    Version,
    Offer,
    Reading,
    Finishing,
    Done,
}

#[derive(Default)]
struct Peer {
    sequence: u16,
    phase: Phase,
    case: bool,
    offer: Vec<u8>,
    offer_sequence: u16,
    size: usize,
    bytes: Vec<u8>,
    result: Option<BatteryHealth>,
}

fn word(bytes: &[u8], i: usize) -> u16 {
    u16::from_be_bytes([bytes[i], bytes[i + 1]])
}

fn split(bytes: &[u8]) -> Option<(u16, u16, &[u8])> {
    let payload = bytes.get(6..)?;
    // Sequence numbers belong to each sender independently.
    (payload.len() == usize::from(word(bytes, 2)))
        .then(|| (word(bytes, 0), word(bytes, 4), payload))
}

pub(super) fn other_transfer(frame: &[u8]) -> bool {
    let Some((mut kind, _, mut body)) = frame.get(8..).and_then(split) else {
        return false;
    };
    if kind == 0x1b {
        let Some(inner) = body.get(2..).and_then(split) else {
            return false;
        };
        (kind, _, body) = inner;
    }
    matches!(kind, 6 | 8..=11 | 13) || kind == 5 && !body.starts_with(b"MTIC")
}

impl Peer {
    fn message(&mut self, kind: u16, body: &[u8]) -> Vec<u8> {
        self.sequence = self.sequence.wrapping_add(1).max(1);
        [
            kind.to_be_bytes().as_slice(),
            &(body.len() as u16).to_be_bytes(),
            &self.sequence.to_be_bytes(),
            body,
        ]
        .concat()
    }

    fn request(&mut self) -> Vec<u8> {
        let offset = self.bytes.len();
        let size = (self.size - offset).min(CHUNK) as u16;
        let request = [
            &self.offer[6..8],
            &(offset as u32).to_be_bytes(),
            &size.to_be_bytes(),
        ]
        .concat();
        self.message(6, &request)
    }

    fn receive(&mut self, id: u16, kind: u16, sequence: u16, body: &[u8]) -> Option<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        match (kind, self.phase) {
            (0, Phase::Sync) if body.is_empty() => {
                self.phase = Phase::Protocol;
                out.push(self.message(1, &[0, 7]));
            }
            (2, Phase::Protocol) => {
                if !matches!(body, [0, 0, 0, 5] | [0, 0, 0, 6] | [0, 0, 0, 6, 0, 0]) {
                    return None;
                }
                self.phase = Phase::Model;
                out.push(self.message(0xffff, QUERY));
            }
            (0xffff, Phase::Model) => {
                self.case = match body.strip_prefix(MODEL)? {
                    b"A3063" | b"A3064" => false,
                    b"A3122" if id != 0 => true,
                    _ => return None,
                };
                self.phase = Phase::Version;
                out.push(self.message(3, &[0, 0, 0, 5]));
            }
            (4, phase) if phase == Phase::Version || self.case => {
                if body.strip_prefix(&[0, 0, 0, 0, 0, 5, 0, 0, 0, 16])? != mtic::VERSION {
                    return None;
                }
                if self.phase == Phase::Version {
                    self.phase = Phase::Offer;
                }
            }
            // An offer may precede the model and version responses. Hold it until verified.
            (5, phase) if phase != Phase::Sync => {
                let newer = sequence.wrapping_sub(self.offer_sequence) as i16 > 0;
                if phase == Phase::Done {
                    // The same asset ID and layout can carry new counters. Only
                    // suppress replays from this peer, allowing sequence rollover.
                    if body == self.offer && !newer {
                        return Some(out);
                    }
                    self.phase = Phase::Offer;
                    self.offer.clear();
                }
                if !self.offer.is_empty() && body != self.offer {
                    return None;
                }
                self.size = mtic::announcement(body)?;
                if self.offer.is_empty() || newer {
                    self.offer_sequence = sequence;
                }
                self.offer = body.to_vec();
                if matches!(self.phase, Phase::Reading | Phase::Finishing) {
                    out.push(self.message(13, body));
                }
            }
            (7, Phase::Reading) => {
                let chunk = body.get(12..)?;
                let offset = self.bytes.len();
                let requested = (self.size - offset).min(CHUNK);
                if body[2..4] != self.offer[6..8]
                    || body[4..8] != (offset as u32).to_be_bytes()
                    || usize::from(word(body, 8)) != requested
                {
                    return Some(out);
                }
                if word(body, 0) != 0
                    || !(1..=requested).contains(&chunk.len())
                    || usize::from(word(body, 10)) != chunk.len()
                {
                    return None;
                }
                self.bytes.extend_from_slice(chunk);
                if self.bytes.len() < self.size {
                    out.push(self.request());
                } else {
                    self.result = mtic::decode(&self.offer, &self.bytes, self.case);
                    self.bytes = Vec::new();
                    let code = if self.result.is_some() { 1 } else { 2 };
                    let reply = [self.offer[6], self.offer[7], 0, code];
                    out.push(self.message(9, &reply));
                    self.phase = Phase::Finishing;
                }
            }
            (15, Phase::Finishing) => {
                if body != [self.offer[6], self.offer[7], 0, 1] || self.result.is_none() {
                    return None;
                }
                self.phase = Phase::Done;
            }
            // A reset, withdrawal or another transfer supersedes this read.
            (0 | 5 | 6 | 8..=13 | 16, _) => return None,
            _ => return Some(out),
        }
        Some(out)
    }

    fn begin(&mut self) -> Option<[Vec<u8>; 2]> {
        // A3122 sometimes sends MTIC without replying to the version query.
        // Its offer, SuperBinary header and embedded payload all have to identify 9B47.
        let ready = self.phase == Phase::Offer || self.case && self.phase == Phase::Version;
        if ready && !self.offer.is_empty() {
            self.phase = Phase::Reading;
            let offer = self.offer.clone();
            return Some([self.message(13, &offer), self.request()]);
        }
        None
    }
}

/// A root earbud can announce at most one other bud and one case. A downstream
/// address is valid only between its reachability and removal notifications.
pub(super) struct Reader {
    peers: BTreeMap<u16, Peer>,
    pub(super) reports: BatteryHealth,
    pub(super) progress: u32,
}

fn wrap(message: &[u8]) -> Vec<u8> {
    [
        HEADER.as_slice(),
        &(message.len() as u16).to_le_bytes(),
        message,
    ]
    .concat()
}

impl Reader {
    pub(super) fn start() -> (Self, Vec<u8>) {
        let mut root = Peer::default();
        let sync = wrap(&root.message(0, &[]));
        (
            Self {
                peers: BTreeMap::from([(0, root)]),
                reports: BatteryHealth::default(),
                progress: 0,
            },
            sync,
        )
    }

    pub(super) fn receive(&mut self, frame: &[u8], now_ms: u64) -> Option<Vec<Vec<u8>>> {
        let data = frame.strip_prefix(&HEADER)?;
        let message = data.get(2..)?;
        if message.len() != usize::from(u16::from_le_bytes([data[0], data[1]])) {
            return None;
        }
        let (kind, sequence, body) = split(message)?;
        if matches!(kind, 0x17 | 0x19) {
            if body.len() != 2 {
                return None;
            }
            let id = word(body, 0);
            if !(1..=65534).contains(&id) {
                return None;
            }
            let full = !self.peers.contains_key(&id) && self.peers.len() == 3 && kind == 0x17;
            let ack = [0, if full { 0x0b } else { 0 }, body[0], body[1]];
            let mut out = vec![wrap(&self.peers.get_mut(&0)?.message(kind + 1, &ack))];
            if kind == 0x19 {
                self.peers.remove(&id);
            } else if !full && !self.peers.contains_key(&id) {
                let sync = self.peers.entry(id).or_default().message(0, &[]);
                out.push(self.relay(id, &sync)?);
            }
            self.progress += 1;
            return Some(out);
        }
        let (id, kind, sequence, body) = if kind == 0x1b {
            let (inner, inner_sequence, payload) = split(body.get(2..)?)?;
            let id = word(body, 0);
            if id == 0 || !self.peers.contains_key(&id) {
                return Some(vec![]);
            }
            (id, inner, inner_sequence, payload)
        } else {
            (0, kind, sequence, body)
        };
        let peer = self.peers.get_mut(&id)?;
        let previous = peer.phase;
        let messages = peer.receive(id, kind, sequence, body)?;
        if previous != peer.phase {
            self.progress += 1;
        }
        if peer.phase == Phase::Done {
            if let Some(report) = peer.result.take() {
                super::merge(&mut self.reports, report, now_ms);
            }
        }
        let mut out = messages
            .iter()
            .map(|message| self.relay(id, message))
            .collect::<Option<Vec<_>>>()?;
        // Downstream discovery can race root discovery. Don't acknowledge or
        // request any MTIC asset until the primary's active version is known.
        if self.identified() {
            let starts: Vec<_> = self
                .peers
                .iter_mut()
                .filter_map(|(&address, peer)| peer.begin().map(|pair| (address, pair)))
                .collect();
            for (address, pair) in starts {
                for message in pair {
                    out.push(self.relay(address, &message)?);
                }
            }
        }
        if !out.is_empty() {
            self.progress += 1;
        }
        Some(out)
    }

    fn relay(&mut self, id: u16, message: &[u8]) -> Option<Vec<u8>> {
        if id == 0 {
            return Some(wrap(message));
        }
        let envelope = [&id.to_be_bytes()[..], message].concat();
        Some(wrap(&self.peers.get_mut(&0)?.message(0x1b, &envelope)))
    }

    pub(super) fn identified(&self) -> bool {
        matches!(
            self.peers[&0].phase,
            Phase::Offer | Phase::Reading | Phase::Finishing | Phase::Done
        )
    }
}
