#!/usr/bin/env python3
"""Read local auto.13 sessions. Never print paths or text from a session."""
import argparse
import csv
import math
import re
from pathlib import Path

PROFILES = ["Otro", "Default", "Balance", "Extreme"]
KEYS = """xhome_preset session_elapsed_ms sample_ms requested_cap_kbps twcc_enabled
twcc_interval_ms twcc_sent twcc_errors safe_recovery presented tx_kbps rx_kbps
video_bandwidth_kbps present_gap_250ms present_gap_max_us present_open_gap_us
shown_age_us queue_full overflow_freezes process_delay_max_us input_wait_max_us
input_changes stamp_matched stamp_missed lab_profile_kbps lab_elapsed_ms
lab_limit_kbps lab_discarded pli_retry repair_open_ms dec_call_max_us
audio_queue_ms rec_skipped rec_write_max_us""".split()


def read(lines):
    footer = re.fullmatch(r"// session_duration_s=\d+, total_rows=(\d+), dropped_rows=(\d+)",
                          lines[-1].strip() if lines else "")
    if not footer or int(footer[2]):
        raise ValueError("CSV sin cierre completo o con muestras perdidas")
    reader = csv.DictReader(lines[:-1])
    names = reader.fieldnames or []
    if len(names) != len(set(names)) or not set(KEYS) <= set(names):
        raise ValueError("Se requiere el formato de perfiles de auto.13")
    rows = []
    for item in reader:
        if None in item or None in item.values():
            raise ValueError("Fila incompleta")
        try:
            values = {k: int(item[k]) for k in KEYS}
        except ValueError:
            raise ValueError("Dato no numérico") from None
        if values["sample_ms"] <= 0 or min(values.values()) < 0:
            raise ValueError("Valores fuera de rango")
        if rows and values["session_elapsed_ms"] <= rows[-1]["session_elapsed_ms"]:
            raise ValueError("El tiempo no avanza")
        rows.append(values)
    if not rows or len(rows) != int(footer[1]):
        raise ValueError("Cantidad de filas incorrecta")
    for k in ("xhome_preset", "requested_cap_kbps", "twcc_enabled", "safe_recovery", "lab_profile_kbps"):
        if len({r[k] for r in rows}) != 1:
            raise ValueError("Sesión con ajustes mezclados")
    if rows[0]["xhome_preset"] >= len(PROFILES):
        raise ValueError("Perfil desconocido")
    return rows


def summarize(rows):
    ms = sum(r["sample_ms"] for r in rows)

    def total(key):
        return sum(r[key] for r in rows)

    def avg(key):
        return round(sum(r[key] * r["sample_ms"] for r in rows) / ms)

    def peak(key):
        return max(r[key] for r in rows)

    def percentile(key, q=95, active=None):
        values = sorted(r[key] for r in rows if active is None or r[active])
        if not values:
            return "—"
        return round(values[math.ceil(len(values) * q / 100) - 1] / 1000, 2)

    stamps = total("stamp_matched") + total("stamp_missed")
    return {
        "s": round(ms / 1000, 2), "FPS": round(total("presented") * 1000 / ms, 2),
        "RX": avg("rx_kbps"), "TX": avg("tx_kbps"), "Video": avg("video_bandwidth_kbps"),
        "Pausas ≥250 ms": total("present_gap_250ms"),
        "Pausa máx.": round(peak("present_gap_max_us") / 1000),
        "Pausa abierta al final": round(rows[-1]["present_open_gap_us"] / 1000),
        "Edad p50": percentile("shown_age_us", 50, "presented"),
        "Edad p95": percentile("shown_age_us", 95, "presented"),
        "Edad p99": percentile("shown_age_us", 99, "presented"),
        "Cola llena": total("queue_full"), "Congelaciones": total("overflow_freezes"),
        "Mando p95": percentile("input_wait_max_us", 95, "input_changes"),
        "Proceso p95": percentile("process_delay_max_us"), "Decode p95": percentile("dec_call_max_us"),
        "Audio en cola máx.": peak("audio_queue_ms"), "Espera de reparación máx.": peak("repair_open_ms"),
        "Reintentos": total("pli_retry"), "Informes TWCC": total("twcc_sent"),
        "Errores TWCC": total("twcc_errors"), "Descartes LAB": total("lab_discarded"),
        "Sellos válidos %": round(100 * total("stamp_matched") / stamps, 2) if stamps else "—",
        "Omitidos REC": total("rec_skipped"), "Escritura REC máx.": round(peak("rec_write_max_us") / 1000),
    }


def report(rows):
    first = rows[0]
    print(f"### {PROFILES[first['xhome_preset']]} · tope {first['requested_cap_kbps']} kbps · "
          f"TWCC {first['twcc_enabled']} · recuperación {first['safe_recovery']} · "
          f"simulador {first['lab_profile_kbps']} kbps\n")
    groups = {"Partida": [r for r in rows if r["session_elapsed_ms"] > 5000]}
    if first["lab_profile_kbps"]:
        for label, lo, hi in [("Previo", 15000, 60000), ("Entrada", 61000, 71000),
                              ("Estable", 71000, 120000), ("Después", 121000, 180000)]:
            groups[label] = [r for r in rows if lo <= r["lab_elapsed_ms"] < hi]
    groups = {k: summarize(g) for k, g in groups.items() if g}
    if not groups:
        raise ValueError("Sin muestras después de los primeros cinco segundos")
    print("| Indicador |", " | ".join(groups), "|")
    print("|---|" + "---:|" * len(groups))
    for key in next(iter(groups.values())):
        print("|", key, "|", " | ".join(str(g[key]) for g in groups.values()), "|")
    print()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("csv", nargs="+", type=Path)
    print("Caudales en kbps y tiempos en ms. Se excluyen los cinco primeros segundos de la partida.")
    print("Edad local por intervalo con imagen. Mando, proceso y decode usan máximos por intervalo.\n")
    for index, path in enumerate(parser.parse_args().csv, 1):
        try:
            report(read(path.read_text().splitlines()))
        except (ValueError, OSError) as exc:
            reason = str(exc) if type(exc) is ValueError else "Error de lectura"
            parser.error(f"CSV {index} · {reason}")
