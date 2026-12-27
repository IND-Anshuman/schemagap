"""Makes everything a release needs: archives, npm packages, Python wheels and checksums.

usage: python scripts/package.py PROGRAMS OUT
PROGRAMS has one folder for each target, such as x86_64-pc-windows-msvc, with the program in it.
Needs only Python 3.11 or later. The same input always gives the same files.
"""
import base64
import gzip
import hashlib
import io
import json
import pathlib
import sys
import tarfile
import tomllib
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
CARGO = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["package"]
VERSION, REPOSITORY, ABOUT = CARGO["version"], CARGO["repository"], CARGO["description"]
LICENSE = (ROOT / "LICENSE").read_bytes()

# Rust target: (npm platform, npm processor, Python platform tags). The Linux programs need no system libraries.
TARGETS = {
    "x86_64-unknown-linux-musl": ("linux", "x64", ["manylinux_2_17_x86_64", "musllinux_1_1_x86_64"]),
    "aarch64-unknown-linux-musl": ("linux", "arm64", ["manylinux_2_17_aarch64", "musllinux_1_1_aarch64"]),
    "x86_64-apple-darwin": ("darwin", "x64", ["macosx_10_12_x86_64"]),
    "aarch64-apple-darwin": ("darwin", "arm64", ["macosx_11_0_arm64"]),
    "x86_64-pc-windows-msvc": ("win32", "x64", ["win_amd64"]),
}


def readme() -> bytes:
    """The package pages of npm and PyPI cannot follow links to files of the repository."""
    text = (ROOT / "README.md").read_text("utf-8")
    for start in ("guide/", "LICENSE", "examples/", "presets/"):
        text = text.replace(f"]({start}", f"]({REPOSITORY}/blob/v{VERSION}/{start}")
    return text.encode()


def tar_gz(path: pathlib.Path, files: list[tuple[str, bytes, bool]]) -> None:
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for name, data, runs in files:
            info = tarfile.TarInfo(name)
            info.size, info.mode = len(data), 0o755 if runs else 0o644
            tar.addfile(info, io.BytesIO(data))
    path.write_bytes(gzip.compress(raw.getvalue(), mtime=0))


def zip_file(path: pathlib.Path, files: list[tuple[str, bytes, bool]]) -> None:
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, data, runs in files:
            info = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
            info.create_system = 3  # Unix, so that the permissions count
            info.external_attr = (0o100755 if runs else 0o100644) << 16
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, data)


def npm(out: pathlib.Path, name: str, about: dict, files: list[tuple[str, bytes, bool]]) -> None:
    package = {"name": name, "version": VERSION, "description": ABOUT, "license": "MIT", "repository": {"type": "git", "url": f"git+{REPOSITORY}.git"}, **about}
    files = [("package.json", json.dumps(package, indent=2).encode() + b"\n", False), ("LICENSE", LICENSE, False), *files]
    tar_gz(out / f"npm-{name}-{VERSION}.tgz", [(f"package/{n}", d, r) for n, d, r in files])


def wheel(out: pathlib.Path, tags: list[str], program: str, data: bytes) -> None:
    info = f"schemagap-{VERSION}.dist-info"
    lines = ["Wheel-Version: 1.0", "Generator: schemagap", "Root-Is-Purelib: false", *(f"Tag: py3-none-{t}" for t in tags)]
    about = [
        "Metadata-Version: 2.4", "Name: schemagap", f"Version: {VERSION}", f"Summary: {ABOUT}", "License-Expression: MIT", "License-File: LICENSE",
        f"Project-URL: Repository, {REPOSITORY}", "Requires-Python: >=3.8", "Description-Content-Type: text/markdown", "",
    ]
    files = [
        (f"schemagap-{VERSION}.data/scripts/{program}", data, True),
        (f"{info}/METADATA", "\n".join(about).encode() + b"\n" + readme(), False),
        (f"{info}/WHEEL", "\n".join(lines).encode() + b"\n", False),
        (f"{info}/licenses/LICENSE", LICENSE, False),
    ]
    digest = lambda d: base64.urlsafe_b64encode(hashlib.sha256(d).digest()).rstrip(b"=").decode()
    record = "".join(f"{n},sha256={digest(d)},{len(d)}\n" for n, d, _ in files) + f"{info}/RECORD,,\n"
    zip_file(out / f"schemagap-{VERSION}-py3-none-{'.'.join(tags)}.whl", [*files, (f"{info}/RECORD", record.encode(), False)])


def main(programs: pathlib.Path, out: pathlib.Path) -> None:
    missing = [t for t in TARGETS if not (programs / t).is_dir()]
    if missing:
        sys.exit(f"no program for {', '.join(missing)}")
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        sys.exit(f"{out} is not empty")
    parts = {}
    for target, (system, processor, tags) in TARGETS.items():
        program = "schemagap.exe" if system == "win32" else "schemagap"
        data = (programs / target / program).read_bytes()
        files = [(program, data, True), ("LICENSE", LICENSE, False), ("README.md", readme(), False)]
        name = f"schemagap-{target}"
        if system == "win32":
            zip_file(out / f"{name}.zip", files)
        else:
            tar_gz(out / f"{name}.tar.gz", files)
        part = f"schemagap-{system}-{processor}"
        parts[part] = VERSION
        page = f"The program for {system} {processor}. Install [schemagap](https://www.npmjs.com/package/schemagap) instead.\n"
        npm(out, part, {"os": [system], "cpu": [processor], "preferUnplugged": True}, [("README.md", page.encode(), False), (f"bin/{program}", data, True)])
        wheel(out, tags, program, data)
    start = (ROOT / "npm" / "schemagap.js").read_bytes()
    main_package = {"bin": {"schemagap": "bin/schemagap.js"}, "engines": {"node": ">=18"}, "keywords": ["postgres", "migrations", "schema", "deploy", "rollback"], "optionalDependencies": parts}
    npm(out, "schemagap", main_package, [("README.md", readme(), False), ("bin/schemagap.js", start, True)])
    sums = "".join(f"{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.name}\n" for f in sorted(out.iterdir()))
    (out / "SHA256SUMS").write_bytes(sums.encode())
    print(sums, end="")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]))
