"""Inspect GreenVita's drain log or a local recording without exposing media.

Intervals are delimited by observed IDRs. A held request is not necessarily
sent. An IDR in this log has not necessarily been accepted by the decoder.
"""
import argparse
from collections import Counter
import csv
from math import ceil
from pathlib import Path
import re
import subprocess


def events(lines):
    groups = []
    counts = Counter()
    for line in lines:
        match = re.match(r"t_ms=(\d+) (idr:|overflow:|kf request held:)", line)
        if not match:
            continue
        now, event = int(match[1]), match[2]
        if event == "idr:":
            groups.append({"t": now, "conceal": [], "held": [], "freeze": []})
            continue
        if not groups:
            counts["before_first_idr"] += 1
            continue
        group = groups[-1]
        if event == "kf request held:":
            group["held"].append(now - group["t"])
            if group["conceal"]:
                counts["held_after_conceal"] += 1
        elif "conceal" in line:
            group["conceal"].append(now - group["t"])
        elif "freeze until idr" in line:
            group["freeze"].append(now - group["t"])
    counts["idr"] = len(groups)
    for i, group in enumerate(groups):
        for key in ("conceal", "held", "freeze"):
            counts[key] += len(group[key])
        counts["conceal_groups"] += bool(group["conceal"])
        counts["held_and_conceal"] += bool(group["held"] and group["conceal"])
        if group["held"] and i + 1 < len(groups):
            counts["held_with_next_idr"] += 1
            delta = groups[i + 1]["t"] - group["t"]
            counts["next_idr_before_280ms"] += delta < 280
            counts["next_idr_400_to_550ms"] += 400 <= delta <= 550
    return counts


def recovery(lines):
    """Classify rejects by RTP order. Do not infer packet loss from a missing event."""
    rows = list(csv.DictReader(lines))
    if not rows or list(rows[0]) != ["us", "event", "rtp", "value"]:
        raise ValueError("Expected a Lab recovery.csv")
    out = Counter()
    partial = False
    if not rows[-1]["us"].startswith("//"):
        partial = True
        out["incomplete"] = 1
    else:
        footer = rows.pop()["us"]
        out["missed"] = int(re.search(r"missed=(\d+)", footer)[1])
        # These are session totals. The rows below may cover only 90 seconds
        # or a subset of episodes, and PliQueued is not a socket receipt.
        fields = ("recover51", "reask_kept", "reask_sent")
        if any(key + "=" in footer for key in fields):
            for key in fields:
                values = re.findall(rf"(?:^|\s){key}=(\S+)", footer)
                if len(values) != 1 or not re.fullmatch(r"[0-9]+", values[0]):
                    raise ValueError("Invalid recovery trial summary")
                out[key] = int(values[0])
            if out["recover51"] != 1 or out["reask_sent"] > out["reask_kept"]:
                raise ValueError("Inconsistent recovery trial summary")
        if "trace51=1" in footer:
            out["episode_trace"] = 1
            for key in ("trimmed", "episodes", "evicted", "marks"):
                match = re.search(rf"\b{key}=(\d+)", footer)
                if not match:
                    raise ValueError("Episode summary missing")
                out[key] = int(match[1])
            out["episodes_cut"] = footer.count(":cut")
            out["episodes_whole"] = footer.count(":whole")
            out["limit_kept"] = int(":limit:" in footer)
            partial = bool(out["trimmed"] or out["episodes_cut"] or out["missed"])
        else:
            out["at_capacity"] = int("full=true" in footer)
    anchor = None
    calls = {"Decoded": [], "IdDecoded": []}
    saw_reject = False
    for row in sorted(rows, key=lambda r: int(r["us"])):
        kind, rtp, us = row["event"], int(row["rtp"]), int(row["us"])
        out[kind] += 1
        if kind == "PliRetry" and out["recover51"]:
            key = {"0": "ordinary", "1": "urgent", "2": "opening"}.get(row["value"], "unknown")
            out["trace_retry_" + key] += 1
        if kind in calls:
            calls[kind].append(int(row["value"]))
        elif partial:
            # A missing IDR between episodes makes cross-row attribution unsafe.
            continue
        elif kind == "IdQueued":
            anchor = rtp, us
            saw_reject = False
        elif kind == "Rejected":
            if anchor is None:
                out["no_idr_yet"] += 1
                continue
            delta = (rtp - anchor[0]) % (2**32)
            if delta == 0 or delta == 2**31:
                out["ambiguous_rtp"] += 1
            elif delta > 2**31:
                out["earlier_rtp"] += 1
            else:
                saw_reject = True
                out["later_rtp"] += 1
                if us - anchor[1] <= 100000:
                    out["later_within_100ms"] += 1
        elif kind == "PliQueued" and anchor and saw_reject:
            out["pli_after_later_reject"] += 1
    for kind, values in calls.items():
        if values:
            out[kind + "_avg_us"] = round(sum(values) / len(values))
            out[kind + "_p95_us"] = sorted(values)[ceil(.95 * len(values)) - 1]
    return out


def units(raw):
    # A single frame from ffprobe in AVC length-prefixed format.
    pos = 0
    while pos < len(raw):
        size = int.from_bytes(raw[pos:pos+4], "big")
        pos += 4
        if not size or pos + size > len(raw):
            raise ValueError("Expected AVC with four-byte NAL lengths")
        yield raw[pos]
        pos += size


def classify(headers):
    slices = [h for h in headers if 1 <= (h & 31) <= 5]
    if not slices:
        return "unknown"
    if any((h & 31) == 5 for h in slices):
        return "idr"
    if all((h & 31) == 1 and (h & 0x60) == 0 for h in slices):
        return "non_reference_candidate"
    return "reference_or_other"


def inspect_mkv(path):
    # Read one packet at a time. No decoded video or audio leaves this machine.
    command = ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_packets",
               "-show_data", "-show_entries", "packet=data", "-of", "default", str(path)]
    counts = Counter()
    with subprocess.Popen(command, stdout=subprocess.PIPE) as proc:
        packet = bytearray()
        for line in proc.stdout:
            if re.match(rb"^[0-9a-fA-F]{8}: ", line):
                packet.extend(bytes.fromhex(line[10:49].decode("ascii")))
            elif line.strip() == b"[/PACKET]":
                counts[classify(units(packet))] += 1
                packet.clear()
        if proc.wait() or not counts:
            raise ValueError("Missing or unreadable video track")
    return counts


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", type=Path, nargs="+")
    for path in parser.parse_args().files:
        if path.suffix.lower() == ".mkv":
            print(dict(inspect_mkv(path)))
        elif path.suffix.lower() == ".csv":
            print(dict(recovery(path.read_text().splitlines())))
        else:
            print(dict(events(path.read_text().splitlines())))
