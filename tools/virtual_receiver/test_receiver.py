import os
from pathlib import Path
import tempfile
import unittest

import numpy as np

from .clock import project
from .receiver import codec_input, compare, decode, playback
from .sender import ELD_HEADER, PCM_HEADER, _pcm, generate
from .timeline import CODED, CONCEAL, ZERO, Fault, decisions, fixed30, read_trace, schedule


class TimelineTests(unittest.TestCase):
    def test_out_of_range_times_are_rejected_without_wrapping(self):
        last = np.iinfo(np.int64).max
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "trace.csv"
            path.write_text(f"send_us\n0\n{last+1}\n")
            with self.assertRaises(ValueError):
                read_trace(path)
        with self.assertRaises(ValueError):
            schedule([0, last], "left", 60000, faults=[Fault("hold", "left", 1, 1)])

    def test_fixed_transition_ends_in_hold(self):
        for report, change in [(136, 96), (142, 102), (30, 0), (40, 10), (41, 1), (23, -7)]:
            send, shift = fixed30(300, report)
            self.assertEqual(shift, change*1000)
            self.assertEqual(send[54], 540000)
            self.assertEqual(send[-1], 2990000+shift)
            self.assertEqual(send[-1]-send[-2], 10000)
        for invalid in [0, 531, 65535]:
            with self.assertRaises(ValueError):
                fixed30(300, invalid)

    def test_one_microsecond_can_cross_deadline(self):
        send = np.arange(60)*10000
        for delay, expected in [(30000, 0), (30001, 1), (50000, 2), (50001, 3)]:
            t = schedule(send, "left", 30000, faults=[Fault("hold","both",12,delay)])
            self.assertEqual(t.summary()["late"], expected)
            self.assertTrue((np.diff(t.arrival) >= 0).all())
            self.assertEqual(decisions(t)[12:16].tolist(),
                             ([CONCEAL,CONCEAL,ZERO][:expected]+[CODED]*(4-expected)))

    def test_clock_drift_preserves_exact_deadline_ties(self):
        # At +250 ppm, 4001 intervals take exactly 40 seconds. At -100 ppm,
        # 9999 intervals take exactly 100 seconds.
        for ppm, index, hold in [(250, 4001, 50000), (-100, 9999, 70000)]:
            send = np.arange(index + 2) * 10000
            for extra, action in [(0, CODED), (1, CONCEAL)]:
                fault = Fault("hold", "left", index, hold + extra)
                t = schedule(send, "left", 60000, ppm, [fault])
                self.assertEqual(t.deadline[index], send[index] + hold)
                self.assertEqual(t.summary()["late"], extra)
                self.assertEqual(decisions(t)[index], action)

    def test_wall_clock_outages_are_independent_of_packet_order_and_pacing(self):
        send = np.arange(10)*10000
        events = [Fault("outage","right",30000,20000), Fault("outage","both",20000,12000)]
        for offset in (-2000,0,2000):
            stamps = send.copy()
            stamps[3] += offset
            for faults in (events,events[::-1]):
                t = schedule(stamps,"right",30000,faults=faults)
                self.assertEqual(t.arrival[1:7].tolist(), [10000,50000,50000,50000,50000,60000])
                self.assertFalse(t.miss.any())
        t = schedule(send,"left",30000,faults=events)
        self.assertEqual(t.arrival[2:6].tolist(), [32000,32000,40000,50000])

    def test_outage_waits_for_release_after_a_hold_and_preserves_a_loss(self):
        events = [Fault("hold","both",1,26000), Fault("loss","right",3,1),
                  Fault("outage","both",35000,20000)]
        t = schedule(np.arange(8)*10000,"right",30000,faults=events)
        self.assertEqual((t.summary()["lost"],t.summary()["late"]), (1,2))
        self.assertEqual(decisions(t)[1:5].tolist(), [CONCEAL,CONCEAL,ZERO,CODED])

    def test_shared_outages_can_exhaust_concealment_in_only_the_faster_ear(self):
        # A 5 ms sender slip leaves exactly 25 ms. Both ears get the same
        # packets, but only one has advanced 52 us at the time of the gap.
        normal = np.arange(260)*10000
        delayed = normal.copy()
        delayed[5:] += 5000
        skew = np.minimum(np.arange(len(normal))*5.2, 52)
        stops = [Fault("outage","both",105000+i*100000,25000) for i in range(24)]
        for send, expected in ((normal, (0, 0)), (delayed, (10, 14))):
            left = schedule(send,"left",30000,faults=stops)
            right = schedule(send,"right",30000,faults=stops,advance_us=skew)
            np.testing.assert_array_equal(left.arrival,right.arrival)
            np.testing.assert_allclose(left.deadline-right.deadline,skew)
            self.assertFalse(decisions(left).any())
            actions = decisions(right)
            self.assertEqual((np.count_nonzero(actions==CONCEAL),
                              np.count_nonzero(actions==ZERO)), expected)

    def test_packet_loss_and_lateness_are_separate(self):
        send = np.arange(60)*10000
        t = schedule(send,"left",30000,faults=[Fault("hold","both",10,55000),
                     Fault("loss","left",11,1), Fault("loss","right",19,2)])
        self.assertEqual((t.summary()["lost"],t.summary()["late"]), (1,2))
        self.assertEqual(decisions(t)[10:14].tolist(),[CONCEAL,CONCEAL,ZERO,CODED])

    def test_gap_cadence_changes_concealment(self):
        for period, zeros in [(9,14), (10,14), (11,0), (12,0)]:
            faults = [Fault("loss","both",1+i*period,1) for i in range(24)]
            a = decisions(schedule(np.arange(300)*10000,"right",30000,faults=faults))
            self.assertEqual(np.count_nonzero(a==ZERO), zeros)
            self.assertEqual(np.count_nonzero(a==CONCEAL), 24-zeros)

    def test_one_stale_frame_takes_priority_over_two_misses(self):
        base = [Fault("loss","both",i,1) for i in [*range(2,20,2),23]]
        for events, expected in [
                ([Fault("loss","both",20,2)],CONCEAL),
                ([Fault("hold","both",20,45000)],CONCEAL),
                ([Fault("hold","both",20,35000),Fault("loss","both",21,1)],ZERO)]:
            t = schedule(np.arange(26)*10000,"left",30000,faults=base+events)
            self.assertEqual(decisions(t)[23],expected)

    def test_timebase_cannot_reset_on_a_late_packet(self):
        t = schedule(np.arange(600)*10000,"left",20000,ppm=100,
                     advance_us=np.minimum(np.arange(600),25)*820)
        self.assertEqual(t.summary()["first_miss"],25)
        self.assertEqual(t.summary()["last_miss"],599)
        self.assertTrue((decisions(t)[27:]==ZERO).all())

    def test_malformed_trace_and_off_grid_cases_fail(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name)/"host.csv"
            for contents in ("t\n0\n1", "send_us\n1\n2", "send_us\n0\n2\n1", "send_us\n0"):
                path.write_text(contents)
                with self.assertRaises(ValueError):
                    read_trace(path)
            path.write_text("send_us\n0\n0\n1245")
            self.assertEqual(read_trace(path).tolist(), [0,0,1245])
        for fault in [Fault("loss","left",7,50), Fault("hold","both",-1,50),
                      Fault("loss","both",99,2), Fault("hold","bad",1,500),
                      Fault("outage","both",-1,100), Fault("outage","right",0,60000001)]:
            with self.assertRaises(ValueError):
                schedule(np.arange(100)*10000,"left",500000,faults=[fault])


class SignalTests(unittest.TestCase):
    def test_coded_bytes_and_commands(self):
        packets = [bytes(16)+b"test"]*3
        self.assertEqual(codec_input(packets, [CODED,CONCEAL,ZERO]),
                         ELD_HEADER+b"\x04\x00test\x00\x00\xff\xff")
        for actions in ([1], [1,1,1,1], [2,3,2]):
            with self.assertRaises(ValueError):
                codec_input(packets, actions)

    def test_equal_clocks_and_signed_sample_offsets(self):
        t = np.arange(5)*10000.
        original = np.random.default_rng(42).standard_normal((2400,2)).astype(np.float32)
        np.testing.assert_array_equal(project(original,t,t),original)
        for offset in (-4,1,3):
            output = project(original,t,t-offset*10000/480)
            np.testing.assert_array_equal(original[:,0],output[:,0])
            np.testing.assert_array_equal(original[8+offset:-8+offset,1],output[8:-8,1])

    def test_fractional_phase_and_silent_channel(self):
        t = np.arange(5)*10000.
        s = np.arange(2400)
        signal = lambda x: np.sin(x * 2*np.pi*1000/48000)
        stereo = np.column_stack((signal(s),signal(s))).astype("f")
        result = project(stereo,t,t-0.5*10000/480)
        np.testing.assert_allclose(result[32:-32,1],signal(s[32:-32]+.5),atol=.0002)
        result[480:960,0]=0
        summary = compare(stereo,result,np.array([0,2,0,0,0]),np.zeros(5))["stereo"]
        self.assertEqual((summary["different_actions"],summary["left_only_silent"]), (1,1))

    @unittest.skipUnless(os.getenv("NTPODS_ELD_ENCODER") and os.getenv("NTPODS_LAB_DECODER"),
                         "Requires encoder and offline lab decoder")
    def test_decoded_shared_and_one_sided_stalls(self):
        decoder = Path(os.environ["NTPODS_LAB_DECODER"])
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            original, packets = generate(Path(os.environ["NTPODS_ELD_ENCODER"]),folder,1)
            clean = decode(decoder,folder,original,len(packets))
            # A common channel swap or downmix in both decodes would otherwise pass.
            raw = b"".join(_pcm(1))[len(PCM_HEADER):]
            source = np.frombuffer(raw, dtype="<f4").reshape(-1, 2)
            aligned = clean[240:240+len(source)]  # FDK AAC-ELD lookahead
            side = source[:, 0] - source[:, 1]
            decoded_side = aligned[:, 0] - aligned[:, 1]
            self.assertGreater(float(side @ decoded_side),
                               0.1 * np.linalg.norm(side) * np.linalg.norm(decoded_side))
            good = np.zeros(len(packets),np.uint8)
            bad = good.copy()
            bad[20:23] = [CONCEAL, CONCEAL, ZERO]
            np.testing.assert_array_equal(playback(decoder,folder,packets,good,good),clean)
            shared = playback(decoder,folder,packets,bad,bad)
            trial = playback(decoder,folder,packets,bad,good)
            np.testing.assert_array_equal(trial[:,0],shared[:,0])
            np.testing.assert_array_equal(trial[:,1],clean[:,1])
            self.assertFalse(shared[22*480:23*480].any())
            self.assertTrue(shared[20*480:22*480].any())
            np.testing.assert_array_equal(trial[35*480:], clean[35*480:])


if __name__ == "__main__":
    unittest.main()
