use super::HEADER;

/// All microphone protocol messages stay out of general IPC and diagnostics,
/// including malformed audio and control acknowledgements.
pub fn is_microphone_message(data: &[u8]) -> bool {
    data.len() >= 6 && data[..4] == HEADER && data[4..6] == [0x58, 0]
}

/// Recognize the audio subtype even when the remaining header is truncated.
/// A live decoder must discard its history across a damaged packet.
pub fn is_audio_packet(data: &[u8]) -> bool {
    data.len() >= 8 && is_microphone_message(data) && data[6..8] == [1, 0]
}

/// Validate the whole SDU before decoding any access unit. Each record is a
/// little-endian timestamp, an 8-bit length and AAC-ELD bytes.
pub fn for_each_au(sdu: &[u8], mut f: impl FnMut(u32, &[u8])) -> bool {
    if !is_audio_packet(sdu) || sdu.len() <= 22 {
        return false;
    }
    let mut off = 22;
    while off < sdu.len() {
        if sdu.len() - off < 5 {
            return false;
        }
        let n = sdu[off + 4] as usize;
        // Mono ELD starts with 8 bits of global_gain and 6 bits of max_sfb.
        // FFmpeg can decode a missing second byte from zero padding as silence.
        if n < 2 || n > sdu.len() - off - 5 {
            return false;
        }
        off += 5 + n;
    }
    off = 22;
    while off < sdu.len() {
        let end = off + 5 + sdu[off + 4] as usize;
        let timestamp = u32::from_le_bytes(sdu[off..off + 4].try_into().unwrap());
        f(timestamp, &sdu[off + 5..end]);
        off = end;
    }
    true
}
