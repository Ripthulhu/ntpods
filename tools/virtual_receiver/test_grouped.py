import unittest

import numpy as np

from .grouped import schedule_packets
from .timeline import CODED, CONCEAL, ZERO, decisions


class GroupedTests(unittest.TestCase):
    def replay(self, widths, missing):
        send = (np.cumsum(widths) - 1) * 10000
        return schedule_packets(send, widths, missing)

    def test_game60_single_au_hold_preserves_positions(self):
        send = np.arange(20) * 10000
        send[3] += 85000
        arrival = np.maximum.accumulate(send)
        game, positions = schedule_packets(arrival, [1] * 20, reserve_us=60000)
        np.testing.assert_array_equal(positions, np.arange(20))
        self.assertEqual((game.summary()["lost"], game.summary()["late"]), (0, 3))
        self.assertEqual(decisions(game)[3:7].tolist(), [CONCEAL, CONCEAL, ZERO, CODED])
        normal, _ = schedule_packets(arrival, [1] * 20, reserve_us=150000)
        self.assertFalse(normal.miss.any())

    def test_normal_duplex_loss_between_two_pairs(self):
        # Under USB pressure the first twelve singles took 11 ms each.
        # A pair took 19 ms, followed by another single and pair.
        send = [i * 11000 for i in range(12)] + [140000, 151000, 170000, 181000]
        t, pos = schedule_packets(send, [1] * 12 + [2, 1, 2, 1], missing=[13], reserve_us=150000)
        self.assertEqual(pos[12:].tolist(), [12, -1, 16, 18])
        self.assertEqual(np.flatnonzero(t.lost).tolist(), [14, 15])
        self.assertEqual(t.arrival[16:18].tolist(), [170000, 170000])
        self.assertEqual(decisions(t)[13:17].tolist(), [CODED, CONCEAL, CONCEAL, CODED])

    def test_hypothetical_pair_at_60_ms_straddles_deadline(self):
        # Pico Game Mode sends singles. Merging two AUs here tests the receiver only.
        for extra, first in [(0, CODED), (1, CONCEAL)]:
            t, _ = schedule_packets([0, 10000, 80000 + extra, 90000], [1, 1, 2, 1],
                                    reserve_us=60000)
            self.assertEqual(t.arrival[2:4].tolist(), [80000 + extra] * 2)
            self.assertEqual(decisions(t)[2:].tolist(), [first, CODED, CODED])

    def test_loss_after_pair_can_shift_later_enqueue_positions(self):
        widths = [1] * 40 + [2] + [1] * 1158
        t, positions = self.replay(widths, [41])
        self.assertEqual(positions[40:43].tolist(), [40, -1, 44])
        self.assertEqual(positions[-1] * 480, 576000)
        self.assertEqual(decisions(t)[41:45].tolist(), [CODED, CONCEAL, CONCEAL, CODED])
        clean, stamps = self.replay(widths, [])
        self.assertEqual(stamps[-1] * 480, 575520)
        self.assertFalse(clean.miss.any())

    def test_actual_gap_and_previous_width_both_bound_the_advance(self):
        for before, dropped, extra in [
                (1, [1], 0), (1, [2], 0), (2, [1], 1), (2, [2], 0),
                (2, [1, 1], 2), (2, [1, 2], 1)]:
            widths = [1, 1, before, *dropped, 1, 1]
            t, pos = self.replay(widths, range(3, 3 + len(dropped)))
            self.assertEqual(pos[-1], sum(widths) - 1 + extra)
            gap = sum(dropped) + extra
            self.assertEqual(int(t.lost.sum()), gap)
            self.assertEqual(int((decisions(t) == ZERO).sum()), max(0, gap - 2))

    def test_two_separate_losses_accumulate(self):
        t, pos = self.replay([1, 1, 2, 1, 1, 2, 1, 1], [3, 6])
        self.assertEqual(pos.tolist(), [0, 1, 2, -1, 6, 7, -1, 11])
        self.assertEqual(int((decisions(t) == CONCEAL).sum()), 4)

    def test_pair_arrives_together_and_only_the_first_unit_is_late(self):
        t, pos = schedule_packets([0, 10000, 175000, 175000], [1, 1, 2, 1])
        self.assertEqual(pos.tolist(), [0, 1, 2, 4])
        self.assertEqual(decisions(t).tolist(), [CODED, CODED, CONCEAL, CODED, CODED])

    def test_invalid_or_unanchored_streams(self):
        for units, loss in [([1, 1, 1], [0]), ([1, 1, 1], [2]), ([1, 3, 1], []),
                            ([1, 0, 1], []), ([1] * 53, range(2, 52))]:
            with self.assertRaises(ValueError):
                self.replay(units, loss)
        with self.assertRaises(ValueError):
            schedule_packets([0, 3, 2], [1, 1, 1])
