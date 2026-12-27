//! Replay synthetic AAP SDUs through the Windows microphone parser and decoder.
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};

const HEADER: [u8; 4] = [4, 0, 4, 0];
#[path = "../../windows/daemon/src/aap/microphone.rs"]
mod aap;
#[path = "../../windows/daemon/src/eld.rs"]
mod eld;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().collect();
    let [_, input, output] = args.as_slice() else {
        return Err("Usage: mic_decode.exe INPUT.frames OUTPUT.s16".into());
    };
    let mut input = BufReader::new(File::open(input)?);
    let mut output = BufWriter::new(File::create_new(output)?);
    let mut decoder = None;
    let mut packet = Vec::new();
    let mut pcm = Vec::new();
    let mut previous = 0;
    let (mut packets, mut malformed, mut decoded_aus, mut decode_errors, mut resets, mut samples) =
        (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    while !input.fill_buf()?.is_empty() {
        let mut header = [0; 10];
        input.read_exact(&mut header)?;
        let arrival = u64::from_le_bytes(header[..8].try_into()?);
        if arrival < previous {
            return Err("Arrival times must be nondecreasing".into());
        }
        previous = arrival;
        packet.resize(u16::from_le_bytes(header[8..].try_into()?) as usize, 0);
        input.read_exact(&mut packet)?;
        packets += 1;
        if !aap::is_audio_packet(&packet) {
            malformed += 1;
            continue;
        }
        if decoder.is_none() {
            decoder = Some(eld::Decoder::new().ok_or("Cannot open AAC-ELD decoder")?);
        }
        let dec = decoder.as_mut().unwrap();
        if dec
            .prepare_packet(arrival / 1000, 1)
            .map_err(|_| "Cannot reset decoder")?
        {
            resets += 1;
        }
        let mut units = 0;
        if let Err(error) = dec.decode_packet(&packet, &mut pcm, |_| units += 1) {
            match error {
                eld::PacketError::Malformed => malformed += 1,
                eld::PacketError::Decode => decode_errors += 1,
            }
            decoder = None;
            resets += 1;
            continue;
        }
        decoded_aus += units;
        samples += pcm.len() as u64;
        for sample in &pcm {
            output.write_all(&sample.to_le_bytes())?;
        }
    }
    output.flush()?;
    println!(
        r#"{{"packets":{packets},"malformed":{malformed},"decoded_aus":{decoded_aus},"decode_errors":{decode_errors},"resets":{resets},"samples":{samples},"sample_rate":48000}}"#
    );
    Ok(())
}
