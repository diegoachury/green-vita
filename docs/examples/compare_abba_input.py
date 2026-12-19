"""Analyze four local xHome CSVs of one Lab flag in A B B A order (auto.9 or later).

A keeps the flag off, B turns it on. Everything else must match. Columns named
*_max_us hold the longest wait of each second, so their p95 is a p95 of maxima,
not the latency of 95 % of the presses.
"""
import argparse
from math import ceil
from pathlib import Path
from statistics import mean

from compare_abba import CONTROLS, parse

FLAGS = ("input_priority", "safe_recovery", "arrival_deadlines", "input_edges")
# Older builds do not write these columns: the code they describe is not there.
OPTIONAL = ("safe_recovery", "arrival_deadlines", "input_edges", "cap_advice")
MIN_ACTIVE = 30
QUEUE_US, LOCAL_US = 120_000, 50_000


def read_arm(path, flag, value, start=10, length=182):
    rows = parse(path, start, length)
    want = dict(CONTROLS, idr_admission=0, input_priority=0, **dict.fromkeys(OPTIONAL, 0))
    want[flag] = value
    for key, number in want.items():
        if key not in rows[0]:
            if key in OPTIONAL and key != flag:
                continue
            raise ValueError(f"{path.name}: falta la columna {key}")
        if any(int(r[key]) != number for r in rows):
            raise ValueError(f"{path.name}: revisar {key}, se esperaba {number}")
    active = sum(int(r["input_changes"]) > 0 for r in rows)
    if active < MIN_ACTIVE:
        raise ValueError(f"{path.name}: solo {active} intervalos con cambios de mando, hacen falta {MIN_ACTIVE}")
    return rows


def p95(values):
    return sorted(values)[ceil(.95 * len(values)) - 1] / 1000


def summary(rows):
    def vector(key, source=rows):
        return [int(r[key]) for r in source]
    active = [r for r in rows if int(r["input_changes"]) > 0]
    queue = [v >= QUEUE_US for v in vector("q_us_max")]
    local = [v >= LOCAL_US for v in vector("process_delay_max_us")]
    changes = sum(vector("input_changes"))
    last = rows[-1]
    return {
        "Intervalos": len(rows),
        "Intervalos con cambios de mando": len(active),
        "Cambios de mando": changes,
        "Cambios fusionados": sum(vector("input_merged")),
        "Espera local, p95 de máximos por intervalo en ms": p95(vector("input_wait_max_us", active)),
        "Espera local, máxima en ms": max(vector("input_wait_max_us", active)) / 1000,
        "Entre consultas, p95 de máximos por intervalo en ms": p95(vector("input_service_gap_max_us", active)),
        "Esperas de al menos 16,667 ms": sum(vector("input_wait_over_16ms")),
        "FPS medios": mean(vector("presented")),
        "Intervalos bajo 30 FPS": sum(v < 30 for v in vector("presented")),
        "Intervalos sin ninguna imagen": sum(v == 0 for v in vector("presented")),
        "Edad local p95 en ms": p95(vector("shown_age_us")),
        "Rechazos": sum(vector("queue_full")),
        "Congelaciones por desbordamiento": sum(vector("overflow_freezes")),
        "Pausas de al menos 100 ms": sum(vector("present_gap_100ms")),
        "Pausa máxima en ms": max(vector("present_gap_max_us")) / 1000,
        "Pausa abierta al final en ms": int(last.get("present_open_gap_us", 0)) / 1000,
        "Errores de decodificación": sum(vector("decode_errors")),
        "Cola de red estimada, máxima en ms": max(vector("q_us_max")) / 1000,
        "Proceso local, máximo en ms": max(vector("process_delay_max_us")) / 1000,
        "Intervalos con cola ≥120 ms": sum(queue),
        "Intervalos con proceso local ≥50 ms": sum(local),
        "Intervalos con ambos": sum(q and p for q, p in zip(queue, local)),
    }


INPUT = ("Espera local, p95 de máximos por intervalo en ms", "Esperas de al menos 16,667 ms")
VIDEO_MAX = ("Rechazos", "Congelaciones por desbordamiento", "Pausas de al menos 100 ms",
             "Edad local p95 en ms", "Intervalos bajo 30 FPS", "Intervalos sin ninguna imagen",
             "Pausa máxima en ms", "Errores de decodificación")


def verdict(a, b, flag):
    """(input better, reasons the video got worse). The trial passes only with
    no reason, and for the two input flags also a better input."""
    better = all(b[k] <= a[k] for k in INPUT) and any(b[k] < a[k] for k in INPUT)
    worse = [k for k in VIDEO_MAX if b[k] > a[k]]
    if b["FPS medios"] < a["FPS medios"]:
        worse.insert(0, "FPS medios")
    if flag.startswith("input"):
        target = better
    else:
        target = any(b[k] < a[k] for k in VIDEO_MAX[:3])
    return better, worse, target and not worse


def compare(paths, flag):
    if len({p.resolve() for p in paths}) != 4:
        raise ValueError("Cada pasada necesita un CSV distinto")
    arms = [read_arm(p, flag, int(arm == "B")) for p, arm in zip(paths, "ABBA")]
    for key in ("clk_arm_mhz", "clk_bus_mhz"):
        if len({r[key] for arm in arms for r in arm}) != 1:
            raise ValueError(f"Reloj variable en {key}")
    # The last row of a group is the end of one arm, so keep the worst open gap.
    groups = [summary(arms[0] + arms[3]), summary(arms[1] + arms[2])]
    singles = [summary(arm) for arm in arms]
    key = "Pausa abierta al final en ms"
    groups[0][key] = max(singles[0][key], singles[3][key])
    groups[1][key] = max(singles[1][key], singles[2][key])
    return singles + groups


def render(paths, flag="input_priority"):
    data = compare(paths, flag)
    a, b = data[4:]
    print(f"Variante B: `{flag}` = 1\n")
    print("| Indicador | A1 | B1 | B2 | A2 | A total | B total |")
    print("|---|---:|---:|---:|---:|---:|---:|")
    for key in a:
        cells = (f"{d[key]:.2f}" if isinstance(d[key], float) else str(d[key]) for d in data)
        print("|", key, "|", " | ".join(cells), "|")
    better, worse, passed = verdict(a, b, flag)
    print("\nMando", "mejor" if better else "sin mejora", "en B.")
    print("Video peor en B:", ", ".join(worse) + "." if worse else "ningún indicador.")
    ratio = b["Cambios de mando"] / a["Cambios de mando"]
    if not .8 <= ratio <= 1.25:
        print(f"La actividad del mando no es comparable, B/A = {ratio:.2f}.")
        passed = False
    print("Resultado exploratorio", "PASS" if passed else "FAIL")
    print("\nLas esperas son máximos de cada segundo, no la latencia de cada pulsación.")
    print("Los intervalos sin imagen cuentan con cero FPS. No se excluye ninguno.")
    print("Que cola y proceso local coincidan en un segundo no indica cuál causó el otro.")
    return passed


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("csv", nargs=4, type=Path, help="A1 B1 B2 A2")
    p.add_argument("--flag", choices=FLAGS, default="input_priority", help="opción que B activa")
    args = p.parse_args()
    render(args.csv, args.flag)
