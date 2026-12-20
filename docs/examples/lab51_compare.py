"""Compare 3 blocks of 4 sessions in ABBA BAAB ABBA order. Only aggregate counters."""
from argparse import ArgumentParser
from math import ceil
from pathlib import Path
from statistics import median
import json
from xhome_profiles import read

ORDER = "ABBABAABABBA"


def quantile(ns, p=95):
    ns = sorted(ns)
    return ns[ceil(len(ns)*p/100)-1] if ns else None


def measure(rows):
    def total(key):
        return sum(r[key] for r in rows)
    def q(key):
        return quantile(r[key] for r in rows)
    n = total("presented")
    ms = total("sample_ms")
    if not n or not ms:
        raise ValueError("Sin vídeo")
    valid = total("age_valid") if rows[0].get("observe51") else None
    result = dict(seconds=ms/1000, fps=n*1000/ms, age_coverage=valid/n if valid is not None else None,
                  age95_us=quantile(r["shown_age_us"] for r in rows if r["age_sample"]),
                  input95_us=quantile(r["input_wait_max_us"] for r in rows if r["input_changes"]),
                  changes=total("input_changes"), rejects=total("queue_full"), freezes=total("overflow_freezes"),
                  gaps=total("present_gap_250ms"), open_gap_us=rows[-1]["present_open_gap_us"],
                  worst_gap_us=max(r["present_gap_max_us"] for r in rows), audio95_ms=q("audio_queue_ms"))
    if valid is not None:
        for k in ("audio_empty", "audio_clear", "audio_local_drop", "audio_lost", "audio_plc_ms",
                  "damage_episodes", "damage_bursts", "menu_enter", "menu_exit", "pli_deferred"):
            result[k] = total(k)
    return result


def compare(sessions, experiment):
    if len(sessions) != len(ORDER):
        raise ValueError("Se requieren tres bloques ABBA, BAAB, ABBA")
    if experiment not in ("menu", "plc", "pli"):
        raise ValueError("Experimento desconocido")
    result = {"A": [], "B": []}
    base = sessions[0][0]
    for tag, rows in zip(ORDER, sessions):
        head = rows[0]
        if (not head.get("observe51") or
                any(head[k] != base[k] for k in ("requested_cap_kbps", "twcc_enabled",
                    "xhome_preset", "safe_recovery", "lab_profile_kbps"))):
            raise ValueError("Controles incompatibles")
        if head["plc51"] != (tag=="B" and experiment=="plc") or head["pli51"] != (tag=="B" and experiment=="pli"):
            raise ValueError("Variante inesperada")
        clock = "lab_elapsed_ms" if head["lab_profile_kbps"] else "session_elapsed_ms"
        if rows[-1][clock] < 180000:
            raise ValueError("Sesión corta o desconectada. Conservar como incidente")
        segment = [r for r in rows if 5000 < r[clock] <= 180000]
        if not segment or abs(sum(r["sample_ms"] for r in segment)-175000)>1500:
            raise ValueError("Duraciones incompatibles")
        m = measure(segment)
        menu = tag=="B" and experiment=="menu"
        if m["menu_enter"] != int(menu) or m["menu_exit"] != int(menu):
            raise ValueError("Transición de menú inesperada")
        if menu:
            for event, target in [("menu_enter", 147000), ("menu_exit", 152000)]:
                if abs(next(r[clock] for r in segment if r[event])-target)>2000:
                    raise ValueError("Transición fuera del intervalo")
        m["idr"] = sum(r["au_idr_submitted"] for r in segment)
        result[tag].append(m)
    def mid(tag, k):
        vals = [m[k] for m in result[tag]]
        return median(vals) if None not in vals else None
    def total(tag, k):
        return sum(m[k] for m in result[tag])
    def increased(k):
        return total("B",k)>total("A",k)
    fails, missing = [], []
    if mid("B","fps") < mid("A","fps")-1:
        fails.append("fps")
    for k in ("freezes","gaps","audio_clear","audio_local_drop"):
        if increased(k):
            fails.append(k)
    if any(m["open_gap_us"]>=250000 for arm in result.values() for m in arm):
        fails.append("pausa abierta")
    if any(not .95 <= m["age_coverage"] <= 1 for arm in result.values() for m in arm):
        missing.append("cobertura de edad")
    if min(total(t,"changes") for t in result)<400:
        missing.append("mando")
    for k in ("age95_us","input95_us"):
        if None in (mid("A",k),mid("B",k)):
            missing.append(k)
        elif mid("B",k)>1.1*mid("A",k):
            fails.append(k)
    if experiment=="plc":
        if not total("A","audio_empty") or not total("B","audio_plc_ms"):
            missing.append("exposición a pérdidas de audio")
        elif total("B","audio_empty")*2>total("A","audio_empty"):
            fails.append("vaciados")
        if mid("B","audio95_ms")>mid("A","audio95_ms")+20:
            fails.append("cola de audio")
    if experiment=="pli":
        episodes=total("A","damage_episodes")
        if not episodes or 10*total("A","damage_bursts")<episodes or not total("B","pli_deferred") or not total("A","idr"):
            missing.append("exposición a ráfagas")
        if total("B","idr")*5>4*total("A","idr"):
            fails.append("IDR")
    return dict(sessions=result, medians={t:{k:mid(t,k) for k in result[t][0]} for t in result},
                regressions=fails, incomplete=missing,
                verdict="FAIL" if fails else "INCONCLUSIVE" if missing else "REVIEW")


if __name__=="__main__":
    cli = ArgumentParser(description=__doc__)
    cli.add_argument("experiment",choices=("menu","plc","pli"))
    cli.add_argument("csv",nargs=12,type=Path)
    args=cli.parse_args()
    if len({f.resolve() for f in args.csv}) != 12:
        cli.error("No repetir archivos")
    try:
        print(json.dumps(compare([read(f.read_text().splitlines()) for f in args.csv],args.experiment),indent=2))
    except (ValueError, OSError) as error:
        cli.error(str(error) if isinstance(error,ValueError) else "Lectura fallida")
