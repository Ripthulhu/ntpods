use super::*;
use ntpods_ipc::Command;

fn offer(len: usize) -> Vec<u8> {
    [
        b"MTIC\0\x0a\0\x07".as_slice(),
        &mtic::VERSION,
        &(len as u32).to_be_bytes(),
        &[0, 1],
    ]
    .concat()
}

fn asset(model: &[u8; 5], event: u32, len: usize, side: u8) -> Vec<u8> {
    let size = 109 + len;
    let mut b = vec![0; size];
    for (offset, value) in [
        (0, 2),
        (4, 44),
        (8, size as u32),
        (36, 44),
        (40, 40),
        (44, 40),
        (68, 84),
        (72, 25),
        (76, 109),
        (80, len as u32),
        (84, 0x20158200),
        (88, 5),
        (97, 0x20158201),
        (101, 4),
        (105, event),
    ] {
        b[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    }
    b[12..28].copy_from_slice(&mtic::VERSION);
    b[48..52].copy_from_slice(b"MTIC");
    b[92..97].copy_from_slice(model);
    let p = &mut b[109..];
    if model == b"A3122" {
        p[0x15..0x19].copy_from_slice(b"9B47");
        p[0x25..0x29].copy_from_slice(&event.to_le_bytes());
        p[0x5d..0x5f].copy_from_slice(&15u16.to_le_bytes());
        p[0x69..0x6b].copy_from_slice(&502u16.to_le_bytes());
        p[0x49..0x4d].copy_from_slice(&100u32.to_le_bytes());
        p[0x51..0x55].copy_from_slice(&60u32.to_le_bytes());
    } else {
        p[0x35] = side;
        p[0x40..0x44].copy_from_slice(&0x009102f0u32.to_le_bytes());
        p[0x4c..0x50].copy_from_slice(&event.to_le_bytes());
        p[0x50] = 1;
        p[0x85..0x87].copy_from_slice(&54u16.to_le_bytes());
        p[0x8d..0x8f].copy_from_slice(&583u16.to_le_bytes());
        p[0x91..0x93].copy_from_slice(&58u16.to_le_bytes());
        p[0x71..0x75].copy_from_slice(&0x80000025u32.to_le_bytes());
        p[0x87..0x8d].copy_from_slice(&[38, 0, 27, 0, 251, 255]);
    }
    b
}

#[test]
fn identify_requires_live_supported_metadata_and_commands_are_session_scoped() {
    let mut session = Session::new(0x001122334455, 42);
    let mut state = Snapshot {
        connected: true,
        device_id: "001122334455".into(),
        model: "A3063".into(),
        firmware: "9B47".into(),
        ..Default::default()
    };
    assert!(!eligible(&state, &state.device_id, 42));
    assert!(session.identify(&mut state, true));
    assert!(!session.identify(&mut state, false));
    assert!(eligible(&state, &state.device_id, 42));
    assert!(!eligible(&state, "001122334456", 42));
    assert!(!eligible(&state, &state.device_id, 43));
    state.link_stale = true;
    assert!(!eligible(&state, &state.device_id, 42));
    state.firmware = "9A348".into();
    assert!(session.identify(&mut state, true));
    assert!(state.battery_health.is_none());
    let command = r#"{"cmd":"read_battery_health","device_id":"001122334455","session":42}"#;
    assert!(
        matches!(serde_json::from_str::<Command>(command),Ok(Command::ReadBatteryHealth {session:42,device_id}) if device_id=="001122334455")
    );
}

#[test]
fn foreign_transfer_blocks_queued_and_future_reads_until_reconnect() {
    let address = 0x001122334455;
    let mut session = Session::new(address, 42);
    let mut state = Snapshot {
        connected: true,
        device_id: session.device.clone(),
        model: "A3063".into(),
        firmware: "9B47".into(),
        ..Default::default()
    };
    assert!(reader::other_transfer(&frame(5, b"VERS")));
    assert!(session.identify(&mut state, true));
    let health = state.battery_health.as_mut().unwrap();
    health.pending = true;
    health.left = Some(ntpods_ipc::BatteryHealthReport {
        cycles: Some(54),
        received_ms: 100,
        ..Default::default()
    });
    assert!(session.yield_transfer(&mut state));
    let health = state.battery_health.as_ref().unwrap();
    assert!(health.reconnect_required && !health.pending);
    assert_eq!(health.left.unwrap().cycles, Some(54));
    assert!(!eligible(&state, &state.device_id, 42));
    assert!(!session.yield_transfer(&mut state));
    assert!(session.identify(&mut state, true));
    assert!(!eligible(&state, &state.device_id, 42));

    let mut next = Session::new(address, 43);
    assert!(next.identify(&mut state, false));
    assert!(eligible(&state, &state.device_id, 43));
    assert!(!session.yield_transfer(&mut state));
    assert!(eligible(&state, &state.device_id, 43));

    state.battery_health = None;
    assert!(!next.yield_transfer(&mut state));
    assert!(next.identify(&mut state, false));
    assert!(state.battery_health.unwrap().reconnect_required);
}

#[test]
fn roles_are_not_physical_sides_and_partial_rows_preserve_previous_metrics() {
    let bud = asset(b"A3064", 0x90000, 1015, 2);
    let mut readings = mtic::decode(&offer(bud.len()), &bud, false).unwrap();
    let left = readings.left.unwrap();
    assert_eq!(left.cycles, Some(54));
    assert_eq!(left.capacity_deci_mah, Some(580));
    assert_eq!(left.temperature_c, Some([-5, 27, 38]));
    assert_eq!(left.charging_seconds, Some(0x80000025));
    assert_eq!(readings.right, None);
    let partial = asset(b"A3064", 0x80001, 213, 2);
    merge(
        &mut readings,
        mtic::decode(&offer(partial.len()), &partial, false).unwrap(),
        123,
    );
    let left = readings.left.unwrap();
    assert_eq!(
        (left.received_ms, left.cycles, left.capacity_deci_mah),
        (123, Some(54), Some(583))
    );
    let case = asset(b"A3122", 0x80001, 962, 1);
    let report = mtic::decode(&offer(case.len()), &case, true)
        .unwrap()
        .case
        .unwrap();
    assert_eq!(
        (report.charging_seconds, report.wireless_seconds),
        (Some(100), Some(60))
    );
    assert_eq!(report.capacity_deci_mah, Some(5020));
    assert!(mtic::decode(&offer(case.len()), &case, false)
        .unwrap()
        .case
        .is_none());
}

#[test]
fn corrupt_tables_unknown_events_build_mismatches_and_sentinels_do_not_publish() {
    let mut b = asset(b"A3064", 0x90000, 1015, 1);
    let o = offer(b.len());
    for end in 0..b.len() {
        assert!(mtic::decode(&o, &b[..end], false).is_none());
    }
    for pos in [0, 4, 8, 12, 36, 40, 44, 48, 68, 72, 76, 80] {
        let mut bad = b.clone();
        bad[pos] ^= 0x80;
        assert!(mtic::decode(&o, &bad, false).is_none());
    }
    let mut overlap = b.clone();
    overlap[79] = 108;
    assert!(mtic::decode(&o, &overlap, false).is_none());
    for pos in [92, 105, 109 + 0x40, 109 + 0x35, 109 + 0x50] {
        let mut bad = b.clone();
        bad[pos] ^= 0x40;
        assert_eq!(
            mtic::decode(&o, &bad, false),
            Some(BatteryHealth::default())
        );
    }
    b[109 + 0x85..109 + 0x87].fill(0xff);
    b[109 + 0x71..109 + 0x75].fill(0xff);
    b[109 + 0x87] = 12;
    let report = mtic::decode(&o, &b, false).unwrap().right.unwrap();
    assert_eq!(
        (report.cycles, report.charging_seconds, report.temperature_c),
        (None, None, None)
    );
}

fn frame(kind: u16, body: &[u8]) -> Vec<u8> {
    sequenced(kind, 1, body)
}

fn sequenced(kind: u16, sequence: u16, body: &[u8]) -> Vec<u8> {
    [
        b"\x04\0\x04\0\x4f\0".as_slice(),
        &((body.len() + 6) as u16).to_le_bytes(),
        &kind.to_be_bytes(),
        &(body.len() as u16).to_be_bytes(),
        &sequence.to_be_bytes(),
        body,
    ]
    .concat()
}

fn read(reader: &mut Reader, kind: u16, body: &[u8]) -> Vec<Vec<u8>> {
    reader.receive(&frame(kind, body), 100).unwrap()
}

fn negotiate(r: &mut Reader, b: &[u8]) -> Vec<Vec<u8>> {
    assert_eq!(read(r, 0, &[])[0][14..], [0, 7]);
    assert!(read(r, 5, &offer(b.len())).is_empty());
    assert_eq!(
        read(r, 2, &[0, 0, 0, 6, 0, 0])[0][14..],
        [0xbc, 9, 0x63, 0, 0x20, 0, 0, 0, 1]
    );
    let model = [
        0xbc, 9, 0x63, 0, 0x21, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 5, b'A', b'3', b'0', b'6', b'3',
    ];
    assert_eq!(read(r, 0xffff, &model)[0][14..], [0, 0, 0, 5]);
    read(
        r,
        4,
        &[&[0, 0, 0, 0, 0, 5, 0, 0, 0, 16][..], &mtic::VERSION].concat(),
    )
}

fn transfer(r: &mut Reader, b: &[u8], mut packets: Vec<Vec<u8>>) {
    assert_eq!(packets.remove(0)[14..], offer(b.len()));
    let mut offset = 0;
    while offset < b.len() {
        let request = &packets[0];
        assert_eq!(&request[8..10], &[0, 6]);
        assert_eq!(&request[16..20], &(offset as u32).to_be_bytes());
        let count = (b.len() - offset).min(111);
        let chunk = [
            &[0, 0][..],
            &request[14..],
            &(count as u16).to_be_bytes(),
            &b[offset..offset + count],
        ]
        .concat();
        let mut stale = chunk.clone();
        stale[3] = 9;
        assert!(read(r, 7, &stale).is_empty());
        packets = read(r, 7, &chunk);
        offset += count;
    }
    assert_eq!(&packets[0][14..], &[0, 7, 0, 1]);
}

#[test]
fn early_offer_short_chunks_and_stale_ranges_require_exact_finish_ack() {
    let b = asset(b"A3064", 0x90000, 1015, 1);
    let (mut r, sync) = Reader::start();
    assert_eq!(sync, frame(0, &[]));
    let packets = negotiate(&mut r, &b);
    transfer(&mut r, &b, packets);
    assert!(r.reports.right.is_none());
    assert!(read(&mut r, 15, &[0, 7, 0, 1]).is_empty());
    assert_eq!(r.reports.right.unwrap().cycles, Some(54));
}

#[test]
fn new_offer_sequence_can_reuse_a_completed_asset_layout_and_id() {
    let mut b = asset(b"A3064", 0x90000, 1015, 1);
    let offer = offer(b.len());
    let (mut r, _) = Reader::start();
    let packets = negotiate(&mut r, &b);
    let duplicate = read(&mut r, 5, &offer);
    assert_eq!(duplicate.len(), 1);
    assert_eq!(duplicate[0][8..10], [0, 13]);
    transfer(&mut r, &b, packets);
    read(&mut r, 15, &[0, 7, 0, 1]);
    let progress = r.progress;
    assert!(read(&mut r, 5, &offer).is_empty());
    assert_eq!(r.progress, progress);

    b[109 + 0x85..109 + 0x87].copy_from_slice(&55u16.to_le_bytes());
    let next = sequenced(5, 20, &offer);
    let packets = r.receive(&next, 200).unwrap();
    transfer(&mut r, &b, packets);
    assert_eq!(r.reports.right.unwrap().cycles, Some(54));
    r.receive(&frame(15, &[0, 7, 0, 1]), 200).unwrap();
    let report = r.reports.right.unwrap();
    assert_eq!((report.cycles, report.received_ms), (Some(55), 200));
    assert!(r.receive(&next, 300).unwrap().is_empty());
    assert!(read(&mut r, 5, &offer).is_empty());
}

fn relay(kind: u16, sequence: u16, body: &[u8]) -> Vec<u8> {
    [&[0, 2][..], &sequenced(kind, sequence, body)[8..]].concat()
}

fn negotiate_case(r: &mut Reader, case: &[u8]) -> Vec<Vec<u8>> {
    read(r, 0x17, &[0, 2]);
    read(r, 0x1b, &relay(0, 1, &[]));
    read(r, 0x1b, &relay(2, 2, &[0, 0, 0, 5]));
    let model = [
        0xbc, 9, 0x63, 0, 0x21, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 5, b'A', b'3', b'1', b'2', b'2',
    ];
    read(r, 0x1b, &relay(0xffff, 3, &model));
    assert!(read(r, 0x1b, &relay(5, u16::MAX, &offer(case.len()))).is_empty());
    negotiate(r, &asset(b"A3064", 0x90000, 1015, 1))
}

#[test]
fn early_case_offer_waits_for_verified_root_even_without_case_version() {
    let (mut r, _) = Reader::start();
    let case = asset(b"A3122", 0x80001, 962, 1);
    let out = negotiate_case(&mut r, &case);
    assert_eq!(out.len(), 4);
    assert_eq!(&out[2][14..18], &[0, 2, 0, 13]);
    assert_eq!(&out[3][14..18], &[0, 2, 0, 6]);
    let wrong = [&[0, 0, 0, 0, 0, 5, 0, 0, 0, 16][..], &[0; 16]].concat();
    assert!(r.receive(&frame(0x1b, &relay(4, 1, &wrong)), 100).is_none());
    assert!(r.reports.case.is_none());
}

#[test]
fn relayed_offer_uses_the_inner_sequence_across_rollover() {
    let (mut r, _) = Reader::start();
    let case = asset(b"A3122", 0x80001, 962, 1);
    let mut request = negotiate_case(&mut r, &case).pop().unwrap();
    for (i, chunk) in case.chunks(448).enumerate() {
        let response = [
            &[0, 0][..],
            &request[22..],
            &(chunk.len() as u16).to_be_bytes(),
            chunk,
        ]
        .concat();
        request = read(&mut r, 0x1b, &relay(7, i as u16 + 1, &response))
            .pop()
            .unwrap();
    }
    read(&mut r, 0x1b, &relay(15, 4, &[0, 7, 0, 1]));
    assert_eq!(r.reports.case.unwrap().cycles, Some(15));
    let repeated = relay(5, u16::MAX, &offer(case.len()));
    assert!(r
        .receive(&sequenced(0x1b, 10, &repeated), 200)
        .unwrap()
        .is_empty());
    let next = read(&mut r, 0x1b, &relay(5, 5, &offer(case.len())));
    assert_eq!(next.len(), 2);
    assert_eq!(&next[1][14..18], &[0, 2, 0, 6]);
}

#[test]
fn foreign_transfer_or_reset_never_starts_an_asset_write() {
    let (mut r, _) = Reader::start();
    read(&mut r, 0, &[]);
    assert!(r.receive(&frame(0, &[]), 0).is_none());
    assert!(reader::other_transfer(&frame(5, b"IM4M")));
    assert!(reader::other_transfer(&frame(6, &[0; 8])));
    assert!(reader::other_transfer(&frame(
        0x1b,
        &[&[0, 5][..], &frame(8, &[])[8..]].concat()
    )));
    assert!(!reader::other_transfer(&frame(5, &offer(123))));
    let (mut r, _) = Reader::start();
    let opened = read(&mut r, 0x17, &[0, 2]);
    assert_eq!(opened[0][14..], [0, 0, 0, 2]);
    assert_eq!(opened[1][14..], [0, 2, 0, 0, 0, 0, 0, 1]);
    read(&mut r, 0x19, &[0, 2]);
    assert!(read(&mut r, 0x1b, &[0, 2, 0, 0, 0, 0, 0, 1]).is_empty());
}
