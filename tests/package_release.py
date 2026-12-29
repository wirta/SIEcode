# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only
"""Build the Windows release and pack it with the licenses it must carry.

    python tests/package_release.py

The program is built with the C runtime linked in, so it runs without Microsoft's
Visual C++ runtime installed. `third_party.py` collects the licenses of what others
wrote in it into THIRD_PARTY_LICENSES.txt, as they require. The zip is written to
target/package.
"""
import json
import os
import subprocess
import sys
import zipfile

from third_party import ROOT, TARGET, compiled_packages, list_differences, notices, run

BUILD = ROOT / "target" / "static"
OUT = ROOT / "target" / "package"


def main():
    metadata = json.loads(run("cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"))
    version = metadata["packages"][0]["version"]
    packages = compiled_packages()
    text, missing = notices(packages)
    if missing or (differences := list_differences(packages)):
        sys.exit("\n".join([f"{name} has no license to pass on" for name in missing] or differences))
    env = dict(os.environ, RUSTFLAGS="-C target-feature=+crt-static")
    subprocess.run(["cargo", "build", "--release", "--locked", "--target", TARGET, "--target-dir", str(BUILD)],
                   cwd=ROOT, check=True, env=env)
    exe = BUILD / TARGET / "release" / "siecode.exe"
    if b"vcruntime140.dll" in exe.read_bytes().lower():
        sys.exit("the program still needs vcruntime140.dll")
    OUT.mkdir(parents=True, exist_ok=True)
    name = f"siecode-{version}-windows-x64"
    archive = OUT / f"{name}.zip"
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as pack:
        pack.write(exe, f"{name}/siecode.exe")
        pack.write(ROOT / "LICENSE", f"{name}/LICENSE.txt")
        pack.write(ROOT / "README.md", f"{name}/README.md")
        pack.writestr(f"{name}/THIRD_PARTY_LICENSES.txt", text)
    print(f"{archive} ({archive.stat().st_size / 1e6:.1f} MB)")


if __name__ == "__main__":
    main()
