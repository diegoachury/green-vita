"""Analyze four local xHome CSVs. Compare the same build and scene in A B B A order."""
import argparse
import csv
from math import ceil
from pathlib import Path
from statistics import mean

CONTROLS = dict(auto_active=0, auto_observe=0, lab_profile_kbps=0, twcc_enabled=0,
                lab_limit_kbps=0, requested_cap_kbps=5000, enc_width=1280, enc_height=720)


def parse(path, start, length):
    """Rows of one complete window. `decode_errors` is a session total in the
    CSV: it becomes the errors of each second."""
    lines = path.read_text(encoding="utf-8-sig").splitlines()
    end = next((s for s in reversed(lines) if "dropped_rows=" in s), "")
    if not end.strip().endswith("dropped_rows=0"):
        raise ValueError(f"{path.name}: registro incompleto")
    rows, before = [], 0
    for r in csv.DictReader(s for s in lines if not s.startswith("//")):
        total = int(r["decode_errors"])
        r["decode_errors"], before = total - before, total
        if start <= int(r["t_s"]) < start + length:
            rows.append(r)
    if [int(r["t_s"]) for r in rows] != list(range(start, start + length)):
        raise ValueError(f"{path.name}: intervalos incompletos o repetidos")
    return rows


def read_arm(path, expected, start=10, length=182):
    rows = parse(path, start, length)
    for k, v in dict(CONTROLS, idr_admission=expected).items():
        if any(int(r[k]) != v for r in rows):
            raise ValueError(f"{path.name}: revisar {k}")
    return rows


def summary(rows):
    def vector(k):
        return [int(r[k]) for r in rows]
    def total(k):
        return sum(vector(k))
    def p95(k):
        return sorted(vector(k))[ceil(.95 * len(rows)) - 1] / 1000
    return {
        "Intervalos": len(rows),
        "FPS medios": mean(vector("presented")),
        "Intervalos bajo 30 FPS": sum(x < 30 for x in vector("presented")),
        "Video medio en kbps": mean(vector("video_bandwidth_kbps")),
        "Edad local p95 en ms": p95("shown_age_us"),
        "Rechazos": total("queue_full"),
        "Congelaciones por desbordamiento": total("overflow_freezes"),
        "Pausas de al menos 100 ms": total("present_gap_100ms"),
        "Pausa máxima en ms": max(vector("present_gap_max_us")) / 1000,
        "Máximo por intervalo p95 en ms": p95("present_gap_max_us"),
        "Errores de decodificación": total("decode_errors"),
        "Cuadros clave": total("au_idr_submitted"),
        "Cuadros invalidados": total("au_superseded"),
        "Intervalos con daño por huecos": sum(x > 0 for x in vector("dam_holes")),
    }


def render(paths):
    if len(set(p.resolve() for p in paths)) != 4:
        raise ValueError("Cada pasada necesita un CSV distinto")
    rows = [read_arm(path, int(arm == "B")) for path, arm in zip(paths, "ABBA")]
    for k in ("clk_arm_mhz", "clk_bus_mhz"):
        if len({r[k] for trial in rows for r in trial}) != 1:
            raise ValueError(f"Reloj variable en {k}")
    a, b = summary(rows[0] + rows[3]), summary(rows[1] + rows[2])
    print("| Indicador | A1 | B1 | B2 | A2 | A total | B total |")
    print("|---|---:|---:|---:|---:|---:|---:|")
    data = list(map(summary, rows)) + [a, b]
    for key in a:
        print("|", key, "|", " | ".join(f"{d[key]:.2f}" if isinstance(d[key], float)
                                         else str(d[key]) for d in data), "|")
    checks = [b["Rechazos"] < a["Rechazos"]]
    for key in ("Congelaciones por desbordamiento", "Edad local p95 en ms",
                "Pausas de al menos 100 ms", "Errores de decodificación"):
        checks.append(b[key] <= a[key])
    print("\nResultado exploratorio", "PASS" if all(checks) else "FAIL")
    print("Verificar por separado la escena, la calidad visual, la barra y la grabación.")
    print("Los intervalos sin imagen cuentan como cero en los contadores del CSV.")
    print("El hueco final sin recuperación no se incluye en el máximo de pausas.")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("csv", nargs=4, type=Path, help="A1 B1 B2 A2")
    render(p.parse_args().csv)
