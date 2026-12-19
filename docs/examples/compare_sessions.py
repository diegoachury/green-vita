"""Compare exported metrics without publishing sessions or account data."""
import argparse
import csv
from decimal import Decimal, ROUND_HALF_UP
from math import ceil
from pathlib import Path
from statistics import mean


def summary(path, start=6, end=None):
    lines = path.read_text(encoding="utf-8-sig").splitlines()
    raw = list(csv.DictReader(line for line in lines if not line.startswith("//")))
    if not raw:
        raise ValueError(f"No hay muestras en {path.name}")
    if end is None:
        end = int(raw[-1]["t_s"]) - 1
    rows = [r for r in raw if start <= int(r["t_s"]) <= end]
    if [int(r["t_s"]) for r in rows] != list(range(start, end + 1)) or not rows:
        raise ValueError(f"Revisar duración o huecos en {path.name}")
    def values(k):
        return [int(r[k]) for r in rows]
    def tail(k):
        return sorted(values(k))[ceil(.95 * len(rows)) - 1] / 1000
    return [
        ("Intervalos de un segundo", len(rows)),
        ("FPS presentados, media", mean(values("presented"))),
        ("Video recibido, kbps", mean(values("video_bandwidth_kbps"))),
        ("Edad local p95, ms", tail("shown_age_us")),
        ("Máximo de decodificación por intervalo p95, ms", tail("dec_call_max_us")),
        ("Rechazos por cola llena por minuto", 60 * mean(values("queue_full"))),
        ("Congelaciones por desbordamiento por minuto", 60 * mean(values("overflow_freezes"))),
        ("Intervalos por debajo de 30 FPS, %", 100 * mean(v < 30 for v in values("presented"))),
    ]


def show(x):
    return str(Decimal(str(x)).quantize(Decimal("0.1"), rounding=ROUND_HALF_UP)).replace(".", ",")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--start", type=int, default=6, help="First second of candidate")
    parser.add_argument("--end", type=int, help="Last inclusive second of candidate")
    args = parser.parse_args()
    print("| Indicador | Referencia | Prueba | Diferencia |")
    print("|---|---:|---:|---:|")
    for (label, a), (_, b) in zip(summary(args.baseline), summary(args.candidate, args.start, args.end)):
        print(f"| {label} | {show(a)} | {show(b)} | {show(b - a)} |")
