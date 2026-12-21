"""Check an already built VPK against the selected tree, without installing it."""
import argparse
import hashlib
from pathlib import Path
from zipfile import ZipFile

def check(ok, msg):
    if not ok:
        raise SystemExit("FAIL " + msg)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("vpk", type=Path)
    parser.add_argument("--lab", action="store_true", help=argparse.SUPPRESS)  # old invocations
    args = parser.parse_args()
    base = Path(__file__).resolve().parents[1]
    directory = base / "static"
    title, name = b"GVLAB0001", b"greenvita-51"
    assets = {p.relative_to(directory).as_posix(): p for p in directory.rglob("*") if p.is_file()}
    version = next(line.split('"')[1] for line in (base / "Cargo.toml").read_text().splitlines()
                   if line.startswith("version = "))
    with ZipFile(args.vpk) as z:
        files = z.namelist()
        check(len(files) == len(set(files)), "duplicate entry")
        check(set(files) == set(assets) | {"eboot.bin", "sce_sys/param.sfo"}, "unexpected file set")
        check(z.testzip() is None, "damaged archive")
        for filename, path in assets.items():
            check(z.read(filename) == path.read_bytes(), filename)
        sfo = z.read("sce_sys/param.sfo")
        check(title + b"\0" in sfo and name + b"\0" in sfo, "title identity")
        exe = z.read("eboot.bin")
        check(b"ux0:data/greenvita-lab" in exe and b"ux0:data/xcloud-rust" not in exe, "data directory")
        check(version.encode() in exe, "version")
    print("PASS", version, title.decode(), hashlib.sha256(args.vpk.read_bytes()).hexdigest())

if __name__ == "__main__":
    main()
