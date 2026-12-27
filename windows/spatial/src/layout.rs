//! Shared by the IPC settings validator and the renderer. Speaker indices follow
//! WAVEFORMATEXTENSIBLE bit numbers, including side left and right at 9 and 10.

pub const MAX_LAYOUT_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub width: u16,
    pub speakers: [Option<(i16, i16, i16)>; 11],
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            width: 100,
            speakers: [None; 11],
        }
    }
}

impl Layout {
    pub fn parse(line: &[u8]) -> Option<Self> {
        if line.len() > MAX_LAYOUT_BYTES {
            return None;
        }
        let mut words = std::str::from_utf8(line).ok()?.split_ascii_whitespace();
        if words.next()? != "ROOM" {
            return None;
        }
        let width = words.next()?.parse().ok()?;
        if !(50..=500).contains(&width) {
            return None;
        }
        let mut layout = Self {
            width,
            ..Self::default()
        };
        for word in words {
            let mut fields = word.split(',');
            let bit: usize = fields.next()?.parse().ok()?;
            let az: i16 = fields.next()?.parse().ok()?;
            let el: i16 = fields.next()?.parse().ok()?;
            let db: i16 = fields.next().unwrap_or("0").parse().ok()?;
            if !matches!(bit, 0..=5 | 9 | 10)
                || fields.next().is_some()
                || !(-180..=180).contains(&az)
                || !(-90..=90).contains(&el)
                || !(-24..=0).contains(&db)
                || (bit == 3 && (az != 0 || el != 0))
                || layout.speakers[bit].is_some()
            {
                return None;
            }
            layout.speakers[bit] = Some((az, el, db));
        }
        Some(layout)
    }

    pub fn parse_for_mask(line: &[u8], mask: u32) -> Option<Self> {
        Self::parse(line).filter(|layout| {
            matches!(mask, 3 | 0x3f | 0x60f | 0x63f)
                && layout
                    .speakers
                    .iter()
                    .enumerate()
                    .all(|(bit, speaker)| speaker.is_none() || mask & (1 << bit) != 0)
        })
    }
}

pub fn valid_layout(bytes: &[u8]) -> bool {
    Layout::parse(bytes).is_some()
}

pub fn valid_for_mask(bytes: &[u8], mask: u32) -> bool {
    Layout::parse_for_mask(bytes, mask).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_accepts_only_known_speakers_and_finite_integer_settings() {
        assert_eq!(Layout::parse(b"ROOM 100"), Some(Layout::default()));
        assert!(valid_layout(b"ROOM 50 0,-180,90,-24 1,180,-90 3,0,0,-12"));
        assert!(valid_layout(b"ROOM 500"));
        for bad in [
            "ROOM 49",
            "ROOM 501",
            "ROOM -1",
            "ROOM 100 0,1",
            "ROOM 100 6,1,1",
            "ROOM 100 0,-181,0",
            "ROOM 100 0,1,91",
            "ROOM 100 1,45,0,-25",
            "ROOM 100 3,3,0",
            "ROOM 100 3,0,1",
            "ROOM 100 0,0,0 0,0,0",
            "ROOM 100 0,0,0,1",
            "ROOM 100 1,NaN,0",
            "ROOM 100 0,0,0,0,0",
        ] {
            assert!(!valid_layout(bad.as_bytes()), "{bad}");
        }
        assert!(!valid_layout(&[b' '; MAX_LAYOUT_BYTES + 1]));
        assert!(!valid_layout(b"ROOM 100\xff"));
    }

    #[test]
    fn layout_can_be_validated_for_a_specific_mix() {
        for mask in [3, 0x3f, 0x60f, 0x63f] {
            assert!(valid_for_mask(b"ROOM 100 0,-30,15,-3 1,30,0", mask));
            assert_eq!(valid_for_mask(b"ROOM 100 4,-110,0", mask), mask & 0x10 != 0);
            assert_eq!(
                valid_for_mask(b"ROOM 100 9,-110,0", mask),
                mask & 0x200 != 0
            );
        }
        assert!(!valid_for_mask(b"ROOM 100", 0x7ff));
    }
}
