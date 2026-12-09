"""Validate the packaged executable's recorded identity and inner ZIP checksum."""
import argparse
import hashlib
import json
from pathlib import Path
import re
from zipfile import ZipFile

def verify(asset, commit, tag):
    with ZipFile(asset) as archive:
        name = "QingDock/build-info.json"
        records = [entry for entry in archive.infolist() if entry.filename == name]
        if len(records) != 1 or records[0].file_size > 1024:
            raise ValueError("missing, duplicate or oversized build-info.json")
        record = json.loads(archive.read(records[0]))
    if not re.fullmatch(r"[0-9a-f]{40}", commit) or record["commit"] != commit:
        raise ValueError("build identity does not match the checked-out commit")
    version = record["version"]
    if not re.fullmatch(r"(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2}(?:-[0-9A-Za-z]+(?:[.-][0-9A-Za-z]+)*)?", version):
        raise ValueError("invalid packaged version")
    if tag is not None and tag != "v" + version:
        raise ValueError("release tag must match the packaged version")
    sidecar = asset.with_name(asset.name + ".sha256")
    with asset.open("rb") as file:
        digest = hashlib.file_digest(file, "sha256").hexdigest()
    if sidecar.read_text(encoding="ascii").strip() != f"{digest}  {asset.name}":
        raise ValueError("portable ZIP checksum does not match its sidecar")
    print(f"Verified v{version} at {commit[:8]}: {digest}  {asset.name}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("asset", type=Path)
    parser.add_argument("commit")
    parser.add_argument("--tag")
    args = parser.parse_args()
    verify(args.asset, args.commit, args.tag)
