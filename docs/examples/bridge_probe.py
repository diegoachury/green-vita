"""Synthetic video-only feasibility probe. Requires FFmpeg with Apple VideoToolbox."""
import json
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory


def ffmpeg(*args, log="error"):
    return subprocess.run(["ffmpeg", "-nostdin", "-loglevel", log, "-xerror", *args],
                          check=True, capture_output=True, text=True).stderr


def summary(path, fps):
    data = json.loads(subprocess.check_output(["ffprobe", "-v", "error",
        "-show_streams", "-show_packets", "-of", "json", path]))
    frames = [int(packet["size"]) for packet in data["packets"]]
    assert len(frames) == fps * 10
    assert data["streams"][0]["has_b_frames"] == 0
    window = fps // 10
    peak = max(sum(frames[i:i + window]) for i in range(len(frames) - window + 1))
    # Model complete frames offered at constant cadence to a video-only FIFO.
    # No network headers, audio, losses, radio jitter, encoder or decode delay.
    delay_ms = 0.0
    max_ms = 0.0
    for size in frames:
        delay_ms = max(0.0, delay_ms - 1000 / fps) + size * 8 / 2500
        max_ms = max(delay_ms, max_ms)
    print(f"{path.stem:10} {sum(frames)*8/10000:7.1f} {peak*.08:7.1f} {max(frames):6} {max_ms:7.1f}", end="")


def probe(tmp):
    source = tmp / "source.mp4"
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=60", "-t", "10",
           "-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency",
           "-profile:v", "high", "-bf", "0", "-g", "60", "-b:v", "5000k",
           "-maxrate", "5000k", "-bufsize", "2500k", "-an", source)
    print("profile     avg kbps peak100 B_max FIFO_ms SSIM")
    summary(source, 60)
    print()
    scale = "scale=960:540,pad=960:544:0:2"
    for fps in (30, 60):
        for name, opts in (("avg", []), ("match", []), ("cbr", ["-constant_bit_rate", "1"]),
                           ("peak", ["-maxrate", "2700k", "-bufsize", "270k"])):
            out = tmp / f"{name}{fps}.mp4"
            ffmpeg("-i", source, "-vf", f"fps={fps},{scale},format=nv12", "-an",
                   "-c:v", "h264_videotoolbox", "-realtime", "1", "-allow_sw", "0",
                   "-profile:v", "baseline", "-bf", "0", "-g", str(fps), "-b:v",
                   "1890k" if name == "match" else "2500k", *opts, out)
            summary(out, fps)
            ref = f"[1:v]fps={fps},{scale},format=yuv420p[ref];[0:v][ref]ssim"
            log = ffmpeg("-i", out, "-i", source, "-filter_complex", ref,
                         "-f", "null", "-", log="info")
            print(" ", re.search(r"All:([0-9.]+)", log).group(1))


if __name__ == "__main__":
    with TemporaryDirectory() as tmp:
        probe(Path(tmp))
