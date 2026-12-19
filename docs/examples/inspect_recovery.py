"""Inspect GreenVita's drain log or a local recording without exposing media.

Intervals are delimited by observed IDRs. A held request is not necessarily
sent. An IDR in this log has not necessarily been accepted by the decoder.
"""
import argparse
from collections import Counter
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
        else:
            print(dict(events(path.read_text().splitlines())))
