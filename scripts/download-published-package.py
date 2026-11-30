"""Download and verify one published Shotbeam installer for a hosted smoke test."""

import hashlib
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, build_opener


RELEASES = "https://github.com/Therealwh/Shotbeam/releases/download"
PACKAGES = {
    "nsis": "Shotbeam-Setup-{version}-x64.exe",
    "deb": "Shotbeam-{version}-amd64.deb",
    "appimage": "Shotbeam-{version}-x86_64.AppImage",
    "dmg": "Shotbeam-{version}-arm64.dmg",
}


class ReleaseRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        location = urlsplit(newurl)
        if location.scheme != "https" or location.hostname not in {
            "github.com", "release-assets.githubusercontent.com",
        }:
            raise ValueError("Unexpected host or protocol in a release download redirect")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def download(url, target):
    with build_opener(ReleaseRedirect()).open(url, timeout=45) as response, target.open("xb") as file:
        shutil.copyfileobj(response, file)


def verify_manifest(path, expected):
    hashes = {}
    for line in path.read_text(encoding="ascii").splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  ([a-zA-Z0-9._-]+)", line)
        if match is None:
            raise ValueError("Invalid line in SHA256SUMS.txt")
        digest, name = match.groups()
        if name in hashes:
            raise ValueError(f"Repeated package in SHA256SUMS.txt: {name}")
        hashes[name] = digest
    if hashes.keys() != expected:
        raise ValueError("SHA256SUMS.txt does not list the expected four packages")
    return hashes


def main(kind, tag):
    if (
        os.environ.get("GITHUB_ACTIONS") != "true"
        or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted"
    ):
        raise ValueError("This check runs only on disposable GitHub-hosted runners")
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?", tag):
        raise ValueError("Expected a version tag such as v0.1.0-preview.1")
    version = tag[1:]
    names = {kind: name.format(version=version) for kind, name in PACKAGES.items()}
    directory = Path(tempfile.mkdtemp(prefix="shotbeam-package-", dir=os.environ["RUNNER_TEMP"]))
    try:
        manifest = directory / "SHA256SUMS.txt"
        download(f"{RELEASES}/{tag}/{manifest.name}", manifest)
        hashes = verify_manifest(manifest, set(names.values()))
        package = directory / names[kind]
        download(f"{RELEASES}/{tag}/{package.name}", package)
        with package.open("rb") as file:
            actual = hashlib.file_digest(file, "sha256").hexdigest()
        if actual != hashes[package.name]:
            raise ValueError(f"SHA-256 mismatch for {package.name}")
        print(f"Verified {package.name} ({package.stat().st_size} bytes), SHA-256 {actual}")
        with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as output:
            output.write(f"package={package}\nversion={version}\n")
    except BaseException:
        shutil.rmtree(directory)
        raise


if __name__ == "__main__":
    main(*sys.argv[1:])
