# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only
"""Build the release for this system and pack it with the licenses it must carry.

    python tests/package_release.py

`third_party.py` collects the licenses of what others wrote in the program into
THIRD_PARTY_LICENSES.txt, as they require. The package is written to target/package.

Windows: a zip. The program is built with the C runtime linked in, so it runs without
Microsoft's Visual C++ runtime installed.
Linux: a tar.gz with the menu entry, the icon and install.sh. The program needs a C library at
least as new as the one it was built with, so build a release on an old system, as
.github/workflows/package.yml does.
"""
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import zipfile

from third_party import ROOT, TARGET, WINDOWS, compiled_packages, list_differences, notices, run

BUILD = ROOT / "target" / "static"
OUT = ROOT / "target" / "package"


def build(flags):
    env = dict(os.environ, RUSTFLAGS=flags)
    subprocess.run(["cargo", "build", "--release", "--locked", "--target", TARGET, "--target-dir", str(BUILD)],
                   cwd=ROOT, check=True, env=env)
    return BUILD / TARGET / "release" / ("siecode.exe" if WINDOWS else "siecode")


def pack_windows(name, text):
    exe = build("-C target-feature=+crt-static")
    if b"vcruntime140.dll" in exe.read_bytes().lower():
        sys.exit("the program still needs vcruntime140.dll")
    archive = OUT / f"{name}.zip"
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as pack:
        pack.write(exe, f"{name}/siecode.exe")
        pack.write(ROOT / "LICENSE", f"{name}/LICENSE.txt")
        pack.write(ROOT / "README.md", f"{name}/README.md")
        pack.writestr(f"{name}/THIRD_PARTY_LICENSES.txt", text)
    return archive


def pack_linux(name, text):
    # The folders of whoever builds it are nobody else's business.
    home = os.path.expanduser("~")
    program = build(f"--remap-path-prefix={ROOT}=siecode --remap-path-prefix={home}=~").read_bytes()
    newest = max(int(number) for number in re.findall(rb"GLIBC_2\.(\d+)", program))
    print(f"The program needs glibc 2.{newest} or newer.")
    files = [("siecode", program, 0o755)]
    for path in ("assets/linux/install.sh", "assets/linux/siecode.desktop", "LICENSE", "README.md"):
        mode = 0o755 if path.endswith(".sh") else 0o644
        files.append((path.rsplit("/", 1)[-1], (ROOT / path).read_bytes(), mode))
    files.append(("siecode.svg", (ROOT / "assets/siecode-mascot.svg").read_bytes(), 0o644))
    files.append(("THIRD_PARTY_LICENSES.txt", text.encode(), 0o644))
    archive = OUT / f"{name}.tar.gz"
    with tarfile.open(archive, "w:gz") as pack:
        for file, content, mode in files:
            entry = tarfile.TarInfo(f"{name}/{file}")
            entry.size, entry.mode, entry.mtime = len(content), mode, int(os.path.getmtime(ROOT / "Cargo.toml"))
            pack.addfile(entry, io.BytesIO(content))
    return archive


def main():
    metadata = json.loads(run("cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"))
    version = metadata["packages"][0]["version"]
    packages = compiled_packages()
    text, missing = notices(packages)
    if missing or (differences := list_differences(packages)):
        sys.exit("\n".join([f"{name} has no license to pass on" for name in missing] or differences))
    OUT.mkdir(parents=True, exist_ok=True)
    if WINDOWS:
        archive = pack_windows(f"siecode-{version}-windows-x64", text)
    else:
        archive = pack_linux(f"siecode-{version}-linux-x64", text)
    print(f"{archive} ({archive.stat().st_size / 1e6:.1f} MB)")


if __name__ == "__main__":
    main()
