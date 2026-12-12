#!/usr/bin/env python3
"""Generate Flatpak Builder sources for crates.io packages in Cargo.lock."""
import json
import pathlib
import tomllib

root = pathlib.Path(__file__).resolve().parent.parent
lock = tomllib.loads((root / "Cargo.lock").read_text())
sources = []
for crate in lock["package"]:
    source = crate.get("source")
    if source is None:
        continue
    if source != "registry+https://github.com/rust-lang/crates.io-index":
        raise ValueError(f"Unsupported Cargo registry: {source}")
    name, version, checksum = (crate[key] for key in ("name", "version", "checksum"))
    destination = f"cargo/vendor/{name}-{version}"
    sources.extend([
        {
            "type": "archive",
            "archive-type": "tar-gzip",
            "url": f"https://static.crates.io/crates/{name}/{name}-{version}.crate",
            "sha256": checksum,
            "dest": destination,
        },
        {
            "type": "inline",
            "dest": destination,
            "dest-filename": ".cargo-checksum.json",
            "contents": json.dumps({"package": checksum, "files": {}}),
        },
    ])
sources.append({
    "type": "inline",
    "dest": "cargo",
    "dest-filename": "config.toml",
    "contents": '[source.crates-io]\nreplace-with = "vendored"\n[source.vendored]\ndirectory = "/run/build/tributary/cargo/vendor"\n',
})
path = root / "packaging" / "cargo-sources.json"
path.write_text(json.dumps(sources, indent=2) + "\n")
