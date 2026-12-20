import unittest
from xhome_profiles import LAB, KEYS, read, summarize


def example():
    # One pause of 1.5 seconds after 30 pictures in half a second.
    lines = [",".join(KEYS)]
    for t, ms, images, rate in [(500, 500, 30, 4000), (2000, 1500, 0, 0)]:
        r = dict.fromkeys(KEYS, 0)
        r.update(session_elapsed_ms=t, sample_ms=ms, presented=images,
                 xhome_preset=2, video_bandwidth_kbps=rate, shown_age_us=47000,
                 present_open_gap_us=0 if images else 1500000)
        lines.append(",".join(str(r[k]) for k in KEYS))
    lines.append("// session_duration_s=2, total_rows=2, dropped_rows=0")
    return lines


class ProfileSummary(unittest.TestCase):
    def test_elapsed_time_and_open_gap(self):
        r = summarize(read(example()))
        self.assertEqual(r["FPS"], 15)
        self.assertEqual(r["Video"], 1000)
        self.assertEqual(r["Pausa abierta al final"], 1500)
        self.assertEqual(r["Edad p95"], 47)
        self.assertEqual(r["Mando p95"], "—")
        self.assertEqual(r["Sellos válidos %"], "—")

    def test_invalid_sessions(self):
        a, b, c, d = example()
        for invalid in [[a,b,c], [a,b,b,d], [a,b,d], [a,b,c,d[:-1]+"1"],
                        [a,b,c[1:],d], [a,b,c.replace("2,", "3,", 1),d]]:
            with self.assertRaises(ValueError):
                read(invalid)

    def test_legacy_zero_age_is_unavailable(self):
        lines = example()
        lines[1] = lines[1].replace("47000", "0")
        r = summarize(read(lines))
        self.assertEqual(r["Edad p95"], "—")
        self.assertNotIn("Vaciados de audio", r)

    def test_lab_route_and_coverage(self):
        lines = example()
        lines[0] += ",au_idr_submitted," + ",".join(LAB)
        def extras(**values):
            return ",0," + ",".join(str(values.get(k, 0)) for k in LAB)
        lines[1] += extras(observe51=1, direct51=-1, menu51=-1, age_valid=27, audio_local_drop=2)
        lines[2] += extras(observe51=1, menu51=1, menu_enter=1, audio_lost=3, audio_empty=1)
        out = summarize(read(lines))
        self.assertEqual(out["Edad válida %"], 90)
        self.assertEqual(out["Audio perdido"], 3)
        self.assertEqual(out["Audio rechazado local"], 2)
        self.assertEqual(out["Vaciados de audio"], 1)
        self.assertEqual(out["Entradas al menú"], 1)
        for kw in [dict(plc51=1), dict(observe51=1, plc51=1, pli51=1), dict(observe51=1, menu51=2),
                   dict(observe51=1, plc51=1), dict(observe51=1, audio_lost=-1)]:
            lines[2] = example()[2] + extras(**kw)
            with self.assertRaises(ValueError):
                read(lines)
        with self.assertRaises(ValueError):
            read([lines[0].replace("age_valid", "unused")] + lines[1:])
