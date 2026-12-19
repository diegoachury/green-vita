"""python3 -m unittest discover -s docs/examples -p '*_test.py'. Synthetic CSVs."""
import contextlib
import io
import tempfile
import unittest
from pathlib import Path

import compare_abba
import compare_abba_input as tool

BASE = dict(compare_abba.CONTROLS, idr_admission=0, input_priority=0, presented=60, shown_age_us=50_000,
            queue_full=0, overflow_freezes=0, present_gap_100ms=0, present_gap_max_us=20_000,
            decode_errors=0, clk_arm_mhz=444, clk_bus_mhz=222, input_changes=10, input_merged=1,
            input_wait_max_us=25_000, input_wait_over_16ms=1, input_service_gap_max_us=30_000,
            q_us_max=1_000, process_delay_max_us=2_000, video_bandwidth_kbps=4_900,
            au_idr_submitted=0, au_superseded=0, dam_holes=0)
FAST = dict(input_wait_max_us=3_000, input_wait_over_16ms=0, input_service_gap_max_us=6_000)


class Trial(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def csv(self, name, edit=None, footer="// session_duration_s=200 dropped_rows=0", **values):
        rows = []
        for t in range(0, 200):
            row = dict(BASE, t_s=t, **{})
            row.update(values)
            if edit:
                edit(t, row)
            rows.append(row)
        lines = [",".join(rows[0])] + [",".join(map(str, r.values())) for r in rows] + [footer]
        path = self.folder / name
        path.write_text("\n".join(lines) + "\n")
        return path

    def arms(self, a=None, b=None, flag="input_priority", **shared):
        b = dict(shared, **{flag: 1}, **(b or {}))
        a = dict(shared, **{flag: 0}, **(a or {}))
        return [self.csv("a1", **a), self.csv("b1", **b), self.csv("b2", **b), self.csv("a2", **a)]

    def run_tool(self, paths, flag="input_priority"):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            passed = tool.render(paths, flag)
        return passed, out.getvalue()

    def test_better_input_and_equal_video_passes(self):
        passed, text = self.run_tool(self.arms(b=FAST))
        self.assertTrue(passed)
        self.assertIn("p95 de máximos por intervalo", text)

    def test_better_input_with_worse_video_fails(self):
        for worse in (dict(presented=56), dict(queue_full=1), dict(overflow_freezes=1),
                      dict(shown_age_us=65_000), dict(present_gap_100ms=1), dict(present_gap_max_us=1_800_000)):
            passed, text = self.run_tool(self.arms(b=dict(FAST, **worse)))
            self.assertFalse(passed, worse)
            self.assertIn("Mando mejor", text)
            self.assertIn("Resultado exploratorio FAIL", text)

    def test_rows_without_a_picture_stay_in(self):
        def black(t, row):
            if 50 <= t < 60:
                row.update(presented=0)
        paths = self.arms(b=FAST)
        paths[1] = self.csv("b1", black, **dict(FAST, input_priority=1))
        data = tool.compare(paths, "input_priority")
        self.assertEqual(data[1]["Intervalos sin ninguna imagen"], 10)
        self.assertAlmostEqual(data[1]["FPS medios"], 60 * 172 / 182)
        self.assertFalse(self.run_tool(paths)[0])

    def test_queue_and_local_maxima_are_separate(self):
        def peaks(t, row):
            if t == 20:
                row.update(q_us_max=1_636_000, process_delay_max_us=18_000)
            if t == 30:
                row.update(process_delay_max_us=533_000)
            if t == 40:
                row.update(q_us_max=130_000, process_delay_max_us=60_000)
        d = tool.summary(tool.read_arm(self.csv("x", peaks), "input_priority", 0))
        self.assertEqual((d["Cola de red estimada, máxima en ms"], d["Proceso local, máximo en ms"]), (1636, 533))
        self.assertEqual((d["Intervalos con cola ≥120 ms"], d["Intervalos con proceso local ≥50 ms"],
                          d["Intervalos con ambos"]), (2, 2, 1))

    def test_decode_errors_are_a_session_total(self):
        def errors(t, row):
            row.update(decode_errors=2 + (t >= 100) * 3)
        path = self.csv("x", errors)
        self.assertEqual(tool.summary(tool.read_arm(path, "input_priority", 0))["Errores de decodificación"], 3)
        self.assertEqual(compare_abba.summary(compare_abba.read_arm(path, 0))["Errores de decodificación"], 3)

    def test_wait_uses_only_seconds_with_input(self):
        def idle(t, row):
            if t % 2:
                row.update(input_changes=0, input_merged=0, input_wait_max_us=0)
        d = tool.summary(tool.read_arm(self.csv("x", idle), "input_priority", 0))
        self.assertEqual(d["Intervalos con cambios de mando"], 91)
        self.assertEqual(d["Espera local, p95 de máximos por intervalo en ms"], 25)
        with self.assertRaisesRegex(ValueError, "cambios de mando"):
            tool.read_arm(self.csv("y", input_changes=0), "input_priority", 0)

    def test_rejects_wrong_order_flags_windows_and_lost_rows(self):
        a1, b1, b2, a2 = self.arms(b=FAST)
        for wrong in ([b1, a1, a2, b2], [a1, b1, a2, b2], [a1, b1, b1, a2]):
            with self.assertRaises(ValueError):
                tool.compare(wrong, "input_priority")
        for bad in (dict(idr_admission=1), dict(safe_recovery=1), dict(twcc_enabled=1), dict(requested_cap_kbps=3500)):
            with self.assertRaisesRegex(ValueError, next(iter(bad))):
                tool.read_arm(self.csv("z", **bad), "input_priority", 0)
        with self.assertRaisesRegex(ValueError, "registro incompleto"):
            tool.read_arm(self.csv("z", footer="// dropped_rows=4"), "input_priority", 0)
        with self.assertRaisesRegex(ValueError, "intervalos"):
            tool.read_arm(self.csv("z", lambda t, r: r.update(t_s=t + (t > 90))), "input_priority", 0)

    def test_recovery_trial(self):
        freezes = dict(overflow_freezes=1, queue_full=2)
        good = self.arms(a=freezes, flag="safe_recovery")
        self.assertTrue(self.run_tool(good, "safe_recovery")[0])
        self.assertFalse(self.run_tool(self.arms(flag="safe_recovery"), "safe_recovery")[0], "no improvement")
        with self.assertRaisesRegex(ValueError, "falta la columna"):
            tool.compare(self.arms(), "safe_recovery")

    def test_uneven_activity_is_not_comparable(self):
        passed, text = self.run_tool(self.arms(b=dict(FAST, input_changes=5)))
        self.assertFalse(passed)
        self.assertIn("no es comparable", text)


if __name__ == "__main__":
    unittest.main()
