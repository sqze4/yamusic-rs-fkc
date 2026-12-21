"""Set Android SemVer and derive the monotonically increasing versionCode."""
import re
import sys
from pathlib import Path

root = Path(__file__).resolve().parents[1] / "android"
if len(sys.argv) != 2 or not re.fullmatch(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)", sys.argv[1]):
    sys.exit("usage: python3 tools/android-version.py MAJOR.MINOR.PATCH")
version = sys.argv[1]
major, minor, patch = map(int, version.split("."))
code = major * 1_000_000 + minor * 1000 + patch
if minor >= 1000 or patch >= 1000 or not 1 <= code <= 2_100_000_000:
    sys.exit("version outside Android range")
manifest = (root / "AndroidManifest.xml").read_text()
if code < int(re.search(r'android:versionCode="(\d+)"', manifest)[1]):
    sys.exit("version downgrade")
changes = {}
for path, pattern, value in [
    ("Cargo.toml", r'(^version = ")[^"]+', version),
    ("Cargo.lock", r'(^name = "yamusic-rs-android"\nversion = ")[^"]+', version),
    ("AndroidManifest.xml", r'(android:versionCode=")\d+', str(code)),
    ("AndroidManifest.xml", r'(android:versionName=")[^"]+', version),
]:
    data = changes.get(path, (root / path).read_text())
    changes[path], count = re.subn(pattern, lambda m: m[1]+value, data, flags=re.M)
    if count != 1:
        sys.exit(f"unexpected version fields in {path}")
for path, data in changes.items():
    (root / path).write_text(data)
