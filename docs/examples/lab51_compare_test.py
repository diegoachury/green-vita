import unittest
from lab51_compare import compare, ORDER
from xhome_profiles import KEYS, LAB


def session(b, mode="plc"):
    rows = []
    for s in range(1, 182):
        r = dict.fromkeys(KEYS+LAB, 0)
        r.update(observe51=1, plc51=int(b and mode=="plc"), pli51=int(b and mode=="pli"),
                 sample_ms=1000, session_elapsed_ms=1000*s, age_sample=True, presented=60,
                 age_valid=60, input_changes=3, shown_age_us=16000, input_wait_max_us=3100,
                 audio_queue_ms=80, audio_empty=int(s==11 or s==10 and not b),
                 audio_plc_ms=20 if b else 0, au_idr_submitted=1)
        if b and mode=="menu":
            r.update(menu_enter=int(s==147),menu_exit=int(s==152))
        rows.append(r)
    return rows


class TestComparison(unittest.TestCase):
    def test_fail_video_overrides_audio(self):
        trials = [session(c=="B") for c in ORDER]
        self.assertEqual(compare(trials,"plc")["verdict"], "REVIEW")
        trials[2][20]["present_gap_250ms"] = 1
        self.assertEqual(compare(trials,"plc")["verdict"], "FAIL")

    def test_coverage_does_not_pass(self):
        trials = [session(c=="B") for c in ORDER]
        for r in trials[4]:
            r["age_valid"] = 55
        self.assertEqual(compare(trials,"plc")["verdict"], "INCONCLUSIVE")
        with self.assertRaises(ValueError):
            compare(trials[:-1],"plc")
        with self.assertRaises(ValueError):
            compare(trials[::-1][1:] + trials[:1],"plc")

    def test_menu_order(self):
        trials = [session(c=="B","menu") for c in ORDER]
        self.assertEqual(compare(trials,"menu")["verdict"], "REVIEW")
        trials[1][146]["menu_enter"] = 0
        with self.assertRaises(ValueError):
            compare(trials,"menu")

    def test_audio_latency(self):
        trials = [session(c=="B") for c in ORDER]
        for tag, trial in zip(ORDER, trials):
            for r in trial:
                r["audio_queue_ms"] = 101 if tag=="B" else 80
        self.assertIn("cola de audio", compare(trials,"plc")["regressions"])

    def test_trace_never_pairs_across_trimmed_time(self):
        from inspect_recovery import recovery
        lines = ["us,event,rtp,value", "100,IdQueued,1,0", "200000,Rejected,2,6",
                 "// missed=0 full=true window_us=0 trace51=1 trimmed=991 episodes=3 evicted=1 marks=1 ep3=5-20:limit:cut"]
        report = recovery(lines)
        self.assertEqual(report["limit_kept"], 1)
        self.assertEqual(report["episodes_cut"], 1)
        self.assertEqual(report["Rejected"], 1)
        self.assertNotIn("later_rtp", report)
        self.assertNotIn("at_capacity", report)
        lines[-1] = "// missed=0 full=false window_us=90000000"
        self.assertEqual(recovery(lines)["later_rtp"], 1)
