"""Verify the portable ZIP and, on Windows CI, run its unpacked binaries."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from zipfile import ZipFile

INFO = "QingDock/build-info.json"
EXE = "QingDock/QingDock.exe"
FLAG = "QingDock/portable.flag"
PLUGIN = "QingDock/bundled-plugins/url-inspect/plugin.json"
PLUGIN_EXE = "QingDock/bundled-plugins/url-inspect/url-inspect.exe"
REQUIRED = (INFO, EXE, FLAG, PLUGIN, PLUGIN_EXE)



def test_plugin_preflight(root, install):
    """Use an actual inherited stdout pipe with the just-unpacked GUI EXE."""
    exe = root / EXE
    package = (root / PLUGIN).parent.resolve(strict=True)
    candidate = root / "作者 检查"
    candidate.mkdir()
    candidate = candidate.resolve(strict=True)

    def snapshot():
        return {
            path.relative_to(install).as_posix():
                None if path.is_dir() else hashlib.sha256(path.read_bytes()).digest()
            for path in install.rglob("*")
        }

    def check(arguments, code, stage):
        result = subprocess.run(
            [exe, "--check-plugin-folder", *arguments],
            cwd=install, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, timeout=8,
        )
        raw = result.stdout
        if (result.returncode != code or result.stderr or not 0 < len(raw) <= 4096
                or not raw.endswith(b"\n") or raw.count(b"\n") != 1 or b"\x1b" in raw):
            raise ValueError(f"plugin preflight phase {stage} produced an unexpected status or frame")
        report = json.loads(raw.decode("utf-8", errors="strict"))
        fields = {"report_version", "ok", "stage", "message"}
        if code == 0:
            fields.update(("plugin_id", "checked_actions"))
        if (not isinstance(report, dict) or set(report) != fields
                or type(report["report_version"]) is not int or report["report_version"] != 1
                or report["ok"] is not (code == 0) or report["stage"] != stage
                or not isinstance(report["message"], str) or not report["message"]):
            raise ValueError(f"plugin preflight phase {stage} returned an invalid report")
        if code == 0 and (report["plugin_id"] != "example.url-inspect"
                          or type(report["checked_actions"]) is not int or report["checked_actions"] != 1):
            raise ValueError("plugin preflight did not check the packaged expected action")

    before = snapshot()
    manifest_bytes = (root / PLUGIN).read_bytes()
    check([package], 0, "checked")
    check([candidate], 1, "manifest_read")
    (candidate / "plugin.json").write_bytes(manifest_bytes)
    check([candidate], 1, "program_path")
    check(["relative"], 1, "source")
    check([package, "--tray"], 2, "usage")
    no_pipe = subprocess.run(
        [exe, "--check-plugin-folder", package], cwd=install, stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=8,
    )
    if no_pipe.returncode != 2 or no_pipe.stderr:
        raise ValueError("plugin preflight accepted stdout without a pipe")
    if (snapshot() != before or sorted(p.name for p in candidate.iterdir()) != ["plugin.json"]
            or (candidate / "plugin.json").read_bytes() != manifest_bytes):
        raise ValueError("plugin preflight modified the portable directory or author input")
    print("Unpacked plugin preflight passed the local stdout-pipe, failure and no-write probes.")


def test_unpacked(archive, record):
    if os.name != "nt":
        raise ValueError("the unpacked runtime probe requires Windows")
    with tempfile.TemporaryDirectory(prefix="QingDock portable ") as directory:
        root = Path(directory)
        # These are the exact, validated runtime members, not a broad extraction.
        for member in REQUIRED:
            archive.extract(member, root)
        probe = root / "reported-build-info.json"
        install = root / "QingDock"
        subprocess.run([root / EXE, "--write-build-info", probe], cwd=install, check=True, timeout=10)
        if json.loads(probe.read_text(encoding="utf-8")) != record:
            raise ValueError("unpacked EXE does not match the packaged build-info")
        test_plugin_preflight(root, install)
        # Exercise the distributed example from its actual portable directory.
        payload = json.dumps(dict(ApiVersion=1, Action="inspect", Surface="Selection",
                                  Text="https://example.invalid/package-probe?x=1"))
        result = subprocess.run(
            [root / PLUGIN_EXE], cwd=(root / PLUGIN_EXE).parent, input=payload,
            capture_output=True, text=True, encoding="utf-8", check=True, timeout=10,
        )
        if "example.invalid" not in result.stdout or "/package-probe" not in result.stdout:
            raise ValueError("unpacked example plugin returned an unexpected response")
        print("Unpacked Windows executable and example plugin passed local probes.")


def verify(asset, commit, tag, run_unpacked=False):
    sidecar = asset.with_name(asset.name + ".sha256")
    with asset.open("rb") as file:
        digest = hashlib.file_digest(file, "sha256").hexdigest()
    if sidecar.read_text(encoding="ascii").strip() != f"{digest}  {asset.name}":
        raise ValueError("portable ZIP checksum does not match its sidecar")
    with ZipFile(asset) as archive:
        entries = archive.infolist()
        for name in REQUIRED:
            matches = [entry for entry in entries
                       if entry.filename.rstrip("/").casefold() == name.casefold()]
            if len(matches) != 1 or matches[0].filename != name:
                raise ValueError(f"missing, duplicate, or misnamed runtime member: {name}")
        if not 0 < archive.getinfo(INFO).file_size <= 1024:
            raise ValueError("empty or oversized build-info.json")
        if archive.getinfo(FLAG).file_size != 0:
            raise ValueError("portable.flag must be an empty marker")
        if not 0 < archive.getinfo(PLUGIN).file_size <= 32768:
            raise ValueError("empty or oversized example manifest")
        for name in (EXE, PLUGIN_EXE):
            with archive.open(name) as binary:
                if binary.read(2) != b"MZ":
                    raise ValueError(f"not a Windows executable: {name}")
        bad_member = archive.testzip()
        if bad_member is not None:
            raise ValueError(f"corrupt portable ZIP member: {bad_member}")
        manifest = json.loads(archive.read(PLUGIN))
        actions = manifest.get("Actions", [])
        if manifest.get("ApiVersion") != 1 or not any(
            action.get("Id") == "inspect"
            and action.get("Run") == {"Kind": "Process", "Path": "url-inspect.exe"}
            for action in actions
        ):
            raise ValueError("example manifest does not reference the distributed plugin")
        record = json.loads(archive.read(INFO))
        if not re.fullmatch(r"[0-9a-f]{40}", commit) or record["commit"] != commit:
            raise ValueError("build identity does not match the checked-out commit")
        version = record["version"]
        if not re.fullmatch(r"(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2}(?:-[0-9A-Za-z]+(?:[.-][0-9A-Za-z]+)*)?", version):
            raise ValueError("invalid packaged version")
        if tag is not None and tag != "v" + version:
            raise ValueError("release tag must match the packaged version")
        if run_unpacked:
            test_unpacked(archive, record)
    print(f"Verified v{version} at {commit[:8]}: {digest}  {asset.name}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("asset", type=Path)
    parser.add_argument("commit")
    parser.add_argument("--tag")
    parser.add_argument("--run-unpacked", action="store_true", help="execute only locally built, trusted packages")
    args = parser.parse_args()
    verify(args.asset, args.commit, args.tag, args.run_unpacked)
