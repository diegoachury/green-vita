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


LAB = """observe51 plc51 pli51 direct51 menu51 route_to_sdl route_to_direct
menu_enter menu_exit age_valid worker_wait_max_us trace_missed trace_trimmed
audio_lost audio_late audio_local_drop audio_empty audio_clear audio_lost_ms
audio_plc_ms audio_hold_max_us audio_ambiguous video_gap_ambiguous damage_episodes
damage_bursts damage_run_max pli_deferred pli_delay_max_us""".split()


def read(lines):
    footer = re.fullmatch(r"// session_duration_s=\d+, total_rows=(\d+), dropped_rows=(\d+)",
                          lines[-1].strip() if lines else "")
    if not footer or int(footer[2]):
        raise ValueError("CSV sin cierre completo o con muestras perdidas")
    reader = csv.DictReader(lines[:-1])
    names = reader.fieldnames or []
    if len(names) != len(set(names)) or not set(KEYS) <= set(names):
        raise ValueError("Se requiere el formato de perfiles de auto.13")
    lab = bool(set(names).intersection(LAB))
    if lab and not set(LAB + ["au_idr_submitted"]) <= set(names):
        raise ValueError("Telemetría Lab incompleta")
    keys = KEYS + (LAB + ["au_idr_submitted"] if lab else [])
    rows = []
    for item in reader:
        if None in item or None in item.values():
            raise ValueError("Fila incompleta")
        try:
            values = {k: int(item[k]) for k in keys}
        except ValueError:
            raise ValueError("Dato no numérico") from None
        route = ("direct51", "menu51")
        if lab and any(values[k] not in (-1, 0, 1) for k in route):
            raise ValueError("Estado de pantalla inválido")
        if values["sample_ms"] <= 0 or any(v < 0 for k, v in values.items() if k not in route):
            raise ValueError("Valores fuera de rango")
        if rows and values["session_elapsed_ms"] <= rows[-1]["session_elapsed_ms"]:
            raise ValueError("El tiempo no avanza")
        if lab:
            switches = tuple(values[k] for k in LAB[:3])
            if switches not in ((0, 0, 0), (1, 0, 0), (1, 1, 0), (1, 0, 1)):
                raise ValueError("Experimentos incompatibles")
            if rows and switches != tuple(rows[0][k] for k in LAB[:3]):
                raise ValueError("Experimentos mezclados")
        # Older sessions cannot identify partial coverage. Zero with no
        # origin cannot be distinguished from an actual zero latency.
        valid = values["age_valid"] if values.get("observe51") else values["shown_age_us"]
        values["age_sample"] = bool(values["presented"] and valid)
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
    result = {
        "s": round(ms / 1000, 2), "FPS": round(total("presented") * 1000 / ms, 2),
        "RX": avg("rx_kbps"), "TX": avg("tx_kbps"), "Video": avg("video_bandwidth_kbps"),
        "Pausas ≥250 ms": total("present_gap_250ms"),
        "Pausa máx.": round(peak("present_gap_max_us") / 1000),
        "Pausa abierta al final": round(rows[-1]["present_open_gap_us"] / 1000),
        "Edad p50": percentile("shown_age_us", 50, "age_sample"),
        "Edad p95": percentile("shown_age_us", 95, "age_sample"),
        "Edad p99": percentile("shown_age_us", 99, "age_sample"),
        "Cola llena": total("queue_full"), "Congelaciones": total("overflow_freezes"),
        "Mando p95": percentile("input_wait_max_us", 95, "input_changes"),
        "Proceso p95": percentile("process_delay_max_us"), "Decode p95": percentile("dec_call_max_us"),
        "Audio en cola máx.": peak("audio_queue_ms"), "Espera de reparación máx.": peak("repair_open_ms"),
        "Reintentos": total("pli_retry"), "Informes TWCC": total("twcc_sent"),
        "Errores TWCC": total("twcc_errors"), "Descartes LAB": total("lab_discarded"),
        "Sellos válidos %": round(100 * total("stamp_matched") / stamps, 2) if stamps else "—",
        "Omitidos REC": total("rec_skipped"), "Escritura REC máx.": round(peak("rec_write_max_us") / 1000),
    }

    result["Cambios de mando"] = total("input_changes")
    result["Cola de audio p95"] = sorted(r["audio_queue_ms"] for r in rows)[math.ceil(.95 * len(rows))-1]
    if rows[0].get("observe51"):
        result.update({
            "Edad válida %": (round(100 * total("age_valid") / total("presented"), 2)
                              if total("presented") else "—"),
            "Cambio a SDL": total("route_to_sdl"), "Vuelta directa": total("route_to_direct"),
            "Entradas al menú": total("menu_enter"), "Salidas del menú": total("menu_exit"),
            "Espera del trabajador máx.": round(peak("worker_wait_max_us") / 1000, 2),
            "Eventos perdidos": total("trace_missed"), "Eventos recortados": total("trace_trimmed"),
            "Audio perdido": total("audio_lost"), "Audio tardío": total("audio_late"),
            "Audio ambiguo": total("audio_ambiguous"), "Audio rechazado local": total("audio_local_drop"),
            "Vaciados de audio": total("audio_empty"), "Borrados de audio": total("audio_clear"),
            "Audio perdido (ms)": total("audio_lost_ms"), "Audio sintetizado (ms)": total("audio_plc_ms"),
            "Retención de audio máx.": round(peak("audio_hold_max_us") / 1000, 2),
            "Saltos ambiguos": total("video_gap_ambiguous"), "Episodios de daño": total("damage_episodes"),
            "Ráfagas de daño": total("damage_bursts"), "Daños consecutivos máx.": peak("damage_run_max"),
            "PLI aplazados": total("pli_deferred"), "Demora PLI máx.": round(peak("pli_delay_max_us") / 1000, 2),
        })
    return result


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
    if first.get("observe51"):
        print(f"Observación activa · PLC {first['plc51']} · PLI diferido {first['pli51']}\n")
        for r in groups["Partida"]:
            transition = any(r[k] for k in ("menu_enter", "menu_exit", "route_to_sdl", "route_to_direct"))
            phase = "Transición" if transition else "Menú" if r["menu51"] == 1 else "Directa" if r["direct51"] == 1 else "Otra ruta"
            groups.setdefault(phase, []).append(r)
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
