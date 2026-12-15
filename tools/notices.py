"""Generate Windows notices with Python 3.11+ after a locked Cargo build.

Use only the local cache. Read checksum-verified crate archives without
extracting files, running build scripts, or importing dependency code.
"""

from collections import defaultdict
import hashlib
import io
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import tarfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]
TARGET = "x86_64-pc-windows-gnu"
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
PACKAGE = re.compile(r"([\w-]+) v(\S+)(?: \(proc-macro\))?(?: \(\*\))?")
NOTICE = re.compile(
    r"(?:^|[-_.])(?:licen[cs]es?|unlicense|copying|notices?|copyright|"
    r"acknowledg[e]?ments?|patents|authors)(?:$|[-_.])", re.I
)


def packages():
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text("utf-8"))
    hashes = {
        (p["name"], p["version"]): p["checksum"]
        for p in lock["package"] if p.get("source") == REGISTRY
    }
    lines = subprocess.check_output(
        ["cargo", "tree", "--locked", "--offline", "--color", "never",
         "--target", TARGET, "--edges", "normal,build", "--prefix", "none",
         "--format", "{p}"], cwd=ROOT, encoding="utf-8"
    ).splitlines()
    # Cargo prints the local package path on the first line. Never export it.
    root = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["package"]
    if not lines or not lines[0].startswith(f"{root['name']} v{root['version']} ("):
        raise ValueError("Expected the application as the root of the dependency tree")
    selected = {}
    for line in lines[1:]:
        match = PACKAGE.fullmatch(line)
        if not match or match.groups() not in hashes:
            raise ValueError("Unexpected source or Cargo output. Review the locked tree.")
        selected[match.groups()] = hashes[match.groups()]
    if not selected:
        raise ValueError("Empty dependency tree")
    return sorted(selected.items())


def cached_archive(name, checksum):
    home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")).expanduser()
    for path in (home / "registry" / "cache").glob(f"*/{name}.crate"):
        data = path.read_bytes()
        if hashlib.sha256(data).hexdigest() == checksum:
            return data
    raise ValueError(f"Missing or mismatched package {name}. Check the locked build cache.")


def read_crate(name, checksum):
    texts = {}
    manifest = None
    data = cached_archive(name, checksum)
    with tarfile.open(fileobj=io.BytesIO(data), mode="r|gz") as archive:
        for entry in archive:
            if not entry.isfile():
                continue
            path = PurePosixPath(entry.name).relative_to(name)
            if path.as_posix() == "Cargo.toml":
                manifest = tomllib.loads(archive.extractfile(entry).read().decode())["package"]
            elif NOTICE.search(path.name) or path.parent.name.lower() in {"licenses", "licences"}:
                body = archive.extractfile(entry).read().decode("utf-8-sig")
                body = body.replace("\r\n", "\n").strip()
                if body:
                    texts[path.as_posix()] = body
    if not manifest or not manifest.get("license"):
        raise ValueError(f"Check license metadata for {name}")
    return manifest, texts


def render():
    rows = packages()
    out = [
        "Luma Desk | Rust dependency notices", "",
        f"Target: {TARGET}",
        "The list covers normal and build dependencies, including procedural macros.",
        "Build tools may be absent from the executable. Each package's declared license",
        "is shown below. Identical notice texts are grouped by their source files.",
        "FFmpeg is a separate, user-installed executable.", ""
    ]
    documents = defaultdict(list)
    metadata_only = []
    for (name, version), checksum in rows:
        crate = f"{name}-{version}"
        info, files = read_crate(crate, checksum)
        out.append(f"{name} {version}    {info['license']}    https://crates.io/crates/{name}/{version}")
        if not files:
            if info["license"] != "MIT OR Apache-2.0":
                raise ValueError(f"Review missing license text for {crate}")
            authors = [a.split("<")[0].strip() for a in info.get("authors", [])]
            metadata_only.append(f"{crate}    {', '.join(authors)}")
        for filename, body in sorted(files.items()):
            documents[body].append(f"{crate}/{filename}")

    if metadata_only:
        apache = next(body for body in documents if body.startswith("Apache License")
                      and "Version 2.0, January 2004" in body and "END OF TERMS AND CONDITIONS" in body)
        out.extend(["", "Packages with license metadata but no separate license file",
                    "The following packages use the Apache-2.0 option here. Author names",
                    "are from their published manifests. The terms appear below.", *metadata_only])
        documents[apache].extend(line.split()[0] + " (Apache-2.0 option)" for line in metadata_only)

    for body, names in documents.items():
        out.extend(["", "-" * 70, *names, "", body])
    text = "\n".join(out) + "\n"
    if any(str(p).casefold() in text.casefold() for p in (ROOT, Path.home())):
        raise ValueError("Unexpected local path in dependency notices")
    return text, len(rows), len(documents), len(metadata_only)


if __name__ == "__main__":
    text, total, docs, fallback = render()
    (ROOT / "THIRD-PARTY-NOTICES.txt").write_text(text, encoding="utf-8", newline="\n")
    print(f"{total} packages, {docs} unique texts, {fallback} metadata-only packages.")
