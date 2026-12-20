"""Session counters and the events visible in the trace have different scopes."""
import unittest

from inspect_recovery import recovery


class RecoverySummary(unittest.TestCase):
    lines = ["us,event,rtp,value", "50000,PliRetry,0,1"]
    legacy = "// missed=0 full=false window_us=90000000"
    active = " recover51=1 reask_kept=6 reask_sent=4"

    def test_old_control_and_incomplete_do_not_infer_activation(self):
        for log in (self.lines, self.lines+[self.legacy]):
            with self.subTest(log=log):
                counts = recovery(log)
                self.assertNotIn("recover51", counts)
                self.assertNotIn("reask_sent", counts)

    def test_window_is_not_session(self):
        counts = recovery(self.lines+[self.legacy+self.active])
        self.assertEqual(counts["recover51"], 1)
        self.assertEqual(counts["reask_kept"], 6)
        self.assertEqual(counts["reask_sent"], 4)
        self.assertEqual(counts["PliRetry"], 1)

    def test_partial_trace_reports_session_totals(self):
        footer = "// missed=2 trace51=1 trimmed=900 episodes=4 evicted=1 marks=2"
        counts = recovery(self.lines+[footer+self.active])
        self.assertEqual(counts["reask_sent"], 4)
        self.assertEqual(counts["trimmed"], 900)

    def test_active_without_opportunity(self):
        footer = self.legacy+" recover51=1 reask_kept=0 reask_sent=0"
        counts = recovery(self.lines+[footer])
        self.assertIn("reask_sent", counts)
        self.assertEqual(counts["reask_sent"], 0)

    def test_retry_origin_does_not_replace_session_counts(self):
        counts = recovery(self.lines+["60000,PliRetry,0,2", "61000,PliRetry,0,0",
                                     self.legacy+self.active])
        self.assertEqual(counts["reask_sent"], 4)
        self.assertEqual(counts["trace_retry_opening"], 1)
        self.assertEqual(counts["trace_retry_urgent"], 1)
        self.assertEqual(counts["trace_retry_ordinary"], 1)

    def test_malformed_summary(self):
        for tail in (" recover51=1", self.active+" reask_sent=4",
                     " recover51=1 reask_kept=2 reask_sent=3",
                     " recover51=1 reask_kept=2 reask_sent=1x"):
            with self.subTest(tail=tail), self.assertRaises(ValueError):
                recovery(self.lines+[self.legacy+tail])


if __name__ == "__main__":
    unittest.main()
