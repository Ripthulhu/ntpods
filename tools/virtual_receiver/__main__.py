"""Replay normal or fixed Game Mode AAC-ELD without connecting a device."""
import argparse
import csv
import hashlib
import json
import math
from pathlib import Path
import tempfile

import numpy as np

from .clock import project
from .receiver import codec_input, compare, decode, playback
from .sender import ELD_HEADER, generate, read_packets
from .timeline import CODED, CONCEAL, ZERO, PERIOD, Fault, decisions, fixed_game, read_trace, schedule


def event(value):
    try:
        ear, index, amount = value.split(":")
        if ear not in ("both", "left", "right"):
            raise ValueError
        return ear, int(index), int(amount)
    except ValueError as exc:
        raise argparse.ArgumentTypeError("Use both, left or right followed by :start:amount") from exc


def timing(options, packet_count=None):
    # A recorded trace already includes all source clock changes. Don't apply
    # a second finite adjustment or infer the active target from those times.
    target = {"normal": None, "game60": 60, "game30": 30}[options.mode]
    reserve_ms = options.reserve_ms if options.reserve_ms is not None else (target or 150)
    shift = 0
    report = None
    if options.trace:
        send = read_trace(options.trace)
        if packet_count is not None and len(send) != packet_count:
            raise ValueError("Supply exactly one send_us entry per RTP packet")
        source = "relative host trace"
    else:
        count = packet_count if packet_count is not None else options.seconds*100
        if target is None or packet_count is not None:
            send = np.arange(count, dtype=np.int64)*PERIOD
            source = "nominal 10 ms"
        else:
            report = 136 if options.report_ms is None else options.report_ms
            send, shift = fixed_game(count, report, target)
            source = f"modeled fixed {target} ms"
    if not 2 <= len(send) <= 360000:
        raise ValueError("Use 2 to 360,000 packets")
    reserve = round(reserve_ms*1000)+shift
    return send, dict(timing_source=source, mode=options.mode, target_ms=target,
                      input_report_ms=report, initial_reserve_us=reserve,
                      scheduled_shift_us=shift,
                      applied_shift_us=None if options.trace else int(send[-1]-(len(send)-1)*PERIOD))


def run(options, folder, oracle=None):
    if options.out:
        # A trace may itself be named timeline.csv. Never mix old audio with a new run.
        for name in ("timeline.csv", "summary.json", "clean.f32", "trial.f32", "projected.f32"):
            path = options.out / name
            if path.exists() or path.is_symlink():
                raise ValueError(f"Result path already in use: {path}. Choose a fresh output directory.")
    packets = read_packets(options.packets) if options.packets else None
    send, setup = timing(options, len(packets) if packets else None)
    faults = [Fault(kind, *e) for kind in ("hold", "loss", "outage") for e in getattr(options, kind)]
    timelines = [schedule(send, side, setup["initial_reserve_us"], rate, faults)
                 for side, rate in [("left", options.left_ppm), ("right", options.right_ppm)]]
    primer = None
    if packets is None:
        primer = min(len(send), 10 if options.mode == "normal" else 2) if options.prime else 0
        encoded, packets = generate(options.encoder, folder, math.ceil(len(send)/100), options.signal,
                                    prime=options.prime, normal=options.mode == "normal")
        # No final encoder drain or rounding padding in the listening interval.
        packets = packets[:len(send)]
        direct = encoded[:len(ELD_HEADER)+sum(len(p)-14 for p in packets)]
    else:
        direct = codec_input(packets, np.full(len(packets), CODED, dtype=np.uint8))
    clean = decode(options.decoder, folder, direct, len(packets))
    actions, ears = [], {}
    for ear, t in zip(("left", "right"), timelines):
        if oracle is None:
            action, extra = decisions(t), {}
        elif ear == "right" and all(np.array_equal(a,b) for a,b in (
                (t.arrival, timelines[0].arrival), (t.deadline, timelines[0].deadline),
                (t.lost, timelines[0].lost))):
            action, extra = actions[0], ears["left"]["oracle"]
        else:
            action, extra = oracle(packets, t)
        actions.append(action)
        ears[ear] = dict(t.summary(), conceal=int((action == CONCEAL).sum()),
                         zero=int((action == ZERO).sum()), oracle=extra)
    trial = playback(options.decoder, folder, packets, *actions)
    result = {
        **setup,
        "signal": "external RTP" if options.packets else options.signal,
        "silent_primer_aus": primer,
        "send_us_sha256": hashlib.sha256(send.astype("<i8").tobytes()).hexdigest(),
        "faults": [vars(f) for f in faults], "clock_ppm": [options.left_ppm, options.right_ppm],
        "encoder_sha256": hashlib.sha256(options.encoder.read_bytes()).hexdigest() if options.encoder else None,
        "packets_sha256": hashlib.sha256(options.packets.read_bytes()).hexdigest() if options.packets else None,
        "decoder_sha256": hashlib.sha256(options.decoder.read_bytes()).hexdigest(),
        "coded_stream_sha256": hashlib.sha256(direct).hexdigest(),
        "decision_engine": "external replay" if oracle else "480-sample grid model",
        "ears": ears, "aligned_pcm": compare(clean, trial, *actions),
        "peak_deadline_separation_us": float(np.max(np.abs(timelines[0].deadline-timelines[1].deadline))),
    }
    if options.project_clock:
        projected = project(trial, timelines[0].deadline, timelines[1].deadline)
        result["projected_pcm"] = compare(clean, projected, *actions)
    if options.out:
        options.out.mkdir(parents=True, exist_ok=True)
        with (options.out/"timeline.csv").open("x", newline="") as stream:
            writer = csv.writer(stream)
            writer.writerow(["index","send_us","left_arrival_us","right_arrival_us",
                             "left_due_us","right_due_us","left_action","right_action"])
            labels = ("decode","conceal","zero")
            for i, t in enumerate(send):
                writer.writerow([i,t, *["" if x.lost[i] else x.arrival[i] for x in timelines],
                                 *[x.deadline[i] for x in timelines], *[labels[a[i]] for a in actions]])
        (options.out/"summary.json").write_text(json.dumps(result, indent=2, allow_nan=False)+"\n")
        if options.pcm:
            trial.tofile(options.out/"trial.f32")
            clean.tofile(options.out/"clean.f32")
            if options.project_clock:
                projected.tofile(options.out/"projected.f32")
    return result


def parse_args(argv=None):
    cli = argparse.ArgumentParser(description=__doc__,
                                  epilog="For microphone uplink, run python -m tools.virtual_receiver.mic --help")
    inputs = cli.add_mutually_exclusive_group(required=True)
    inputs.add_argument("--encoder", type=Path, help="NTPods AAC-ELD executable")
    inputs.add_argument("--packets", type=Path, help="Length-prefixed single-AU RTP fixture")
    cli.add_argument("--decoder", type=Path, required=True, help="Built fdk_decode.exe")
    cli.add_argument("--mode", choices=("normal","game60","game30"), default="game60",
                     help="Select normal, fixed 60 ms (default) or historical 30 ms")
    cli.add_argument("--signal", choices=("wide","mono","band"),
                     help="Stereo noise near center, identical channels, or centered 300–3400 Hz noise")
    cli.add_argument("--prime", action="store_true", help="Begin with silence (100 ms normal, 20 ms Game Mode)")
    source = cli.add_mutually_exclusive_group()
    source.add_argument("--seconds", type=int, help="Generated duration in seconds (default 12)")
    source.add_argument("--trace", type=Path, help="Single-AU send_us CSV replaces all generated timing")
    cli.add_argument("--report-ms", type=int, help="Modeled fresh report, default 136")
    cli.add_argument("--reserve-ms", type=float,
                     help="Assumed margin after modeled shift or at trace start (default 150, 60 or 30)")
    cli.add_argument("--left-ppm", type=float, default=0)
    cli.add_argument("--right-ppm", type=float, default=0)
    cli.add_argument("--project-clock", action="store_true",
                     help="Also project independent output clocks onto the left time grid")
    for kind, unit in [("hold","microseconds"), ("loss","frames")]:
        cli.add_argument("--"+kind, action="append", type=event, default=[],
                         metavar="EAR:INDEX:"+unit.upper(), help="Repeatable, frame indices start at zero")
    cli.add_argument("--outage", action="append", type=event, default=[],
                     metavar="EAR:START_US:DURATION_US",
                     help="Block delivery for a fixed time interval from trace start. Repeatable.")
    cli.add_argument("--out", type=Path, help="Write summary and per-frame timeline here")
    cli.add_argument("--pcm", action="store_true", help="Also save synthetic raw float32 audio")
    options = cli.parse_args(argv)
    if options.pcm and not options.out:
        cli.error("--pcm requires --out")
    if options.packets and (options.seconds is not None or options.signal or options.prime):
        cli.error("External packets already define the duration, signal and primer")
    if options.report_ms is not None and (options.trace or options.packets or options.mode == "normal"):
        cli.error("Only modeled Windows Game Mode accepts a post-request report")
    if options.seconds is None:
        options.seconds = 12
    options.signal = options.signal or "wide"
    if not 1 <= options.seconds <= 3600 or (options.reserve_ms is not None and not 0 <= options.reserve_ms <= 1000):
        cli.error("Expected 1–3600 seconds and 0–1000 ms of reserve")
    return cli, options


def main(oracle=None):
    cli, options = parse_args()
    with tempfile.TemporaryDirectory() as name:
        try:
            result = run(options, Path(name), oracle)
        except ValueError as exc:
            cli.error(str(exc))
    print(json.dumps(result, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
