"""Run from the repo root with rustc, ffmpeg (libx264 and libopus) and ffprobe."""
from inspect_recovery import inspect_mkv, classify
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]


def run(*args, **options):
    return subprocess.check_output(args, **options)


def ffmpeg(*args):
    return run("ffmpeg", "-nostdin", "-v", "error", "-xerror", *args)


def audio_packets(data):
    pending = bytearray()
    while data:
        assert data[:4] == b"OggS"
        table = data[27:27 + data[26]]
        data = data[27 + len(table):]
        for length in table:
            pending.extend(data[:length])
            data = data[length:]
            if length < 255:
                if not pending.startswith((b"OpusHead", b"OpusTags")):
                    yield bytes(pending)
                pending.clear()
    assert not pending


def frame_hashes(path):
    output = ffmpeg("-i", path, "-map", "0:v", "-fps_mode", "passthrough",
                    "-f", "framemd5", "-")
    return [line.split(b",")[-1].strip() for line in output.splitlines()
            if not line.startswith(b"#")]


def check(d):
    video = d / "in.h264"
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=60", "-t", "2",
           "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency",
           "-profile:v", "baseline", "-bf", "0", "-x264-params",
           "aud=1:keyint=60:scenecut=0", "-f", "h264", video)
    opus = ffmpeg("-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
                  "-t", "2", "-ac", "2", "-c:a", "libopus", "-frame_duration", "20",
                  "-f", "opus", "-")
    raw = video.read_bytes()
    indices = [m.start() for m in re.finditer(b"\x00\x00\x00\x01\x09", raw)]
    assert len(indices) == 120
    samples = []
    for i, (a, b) in enumerate(zip(indices, indices[1:] + [len(raw)])):
        frame = raw[a:b]
        key = b"\x00\x00\x01\x65" in frame
        samples.append((i / 60, 2 if key else 1, i * 1500, frame))
    packets = list(audio_packets(opus))
    samples.extend((i / 50, 0, i * 960, packet) for i, packet in enumerate(packets))
    with (d / "samples.bin").open("wb") as stream:
        for _, kind, ticks, payload in sorted(samples, key=lambda s: s[0]):
            stream.write(struct.pack("<BII", kind, (0xfffff000 + ticks) % 2**32, len(payload)))
            stream.write(payload)
    binary = d / "recording-test"
    run("rustc", "--edition=2024", "--test", ROOT / "tools/recording_test.rs", "-o", binary)
    run(binary, "--ignored", "recording::tests::synthetic", env=dict(os.environ, GV_FIXTURE=str(d)))
    result, = d.glob("*.mkv")
    ffmpeg("-i", result, "-f", "null", "-")
    meta = json.loads(run("ffprobe", "-v", "error", "-count_packets", "-show_streams",
                          "-of", "json", result))["streams"]
    assert [s["codec_name"] for s in meta] == ["h264", "opus", "ass"]
    assert int(meta[2]["nb_read_packets"]) == 2
    assert b"FPS" in ffmpeg("-i", result, "-map", "0:s", "-f", "srt", "-")
    assert (meta[0]["width"], meta[0]["height"]) == (1280, 720)
    assert int(meta[0]["nb_read_packets"]) == 120
    assert int(meta[1]["nb_read_packets"]) == len(packets)
    assert frame_hashes(result) == frame_hashes(video)
    assert classify([0x01, 0x01]) == "non_reference_candidate"
    assert classify([0x01, 0x41]) == "reference_or_other"
    assert classify([0x67, 0x68]) == "unknown"
    counts = inspect_mkv(result)
    assert counts["idr"] == 2 and sum(counts.values()) == 120
    remux = ffmpeg("-i", result, "-map", "0:a", "-c:a", "copy", "-f", "opus", "-")
    assert list(audio_packets(remux)) == packets
    print(f"PASS 120 matching H.264 frames and {len(packets)} identical Opus packets, RTP wrap on both tracks")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(tmp))
