#!/usr/bin/env python3
"""Shaders in Slang made into SPIR-V that AGX takes (docs/AGX.md, "Shaders in Slang").

    scripts/slang.py [--check] [--whole] [--quiet] [file.slang ...]

Every shader of a file becomes a module of its own whose entry point is `main`, beside the file: `lit.slang` with a shader for
corners and one for pixels gives `lit.vert.spv` and `lit.frag.spv`. With `--whole` the file becomes one module (`lit.spv`) whose
entry points keep their names. Without files: all of gfx/shaders.

`--check` writes nothing and fails when what is there is not what the sources give.

The compiler is not part of the repository. The first run fetches it, one version whose SHA-256 is written down here, and
builds a small program around its library (tools/slang/slangc.cpp; needs a C++ compiler) in target/slang. Nothing the system
image is made of needs it: the modules are in the repository.
"""
import concurrent.futures, hashlib, os, platform, shutil, subprocess, sys, tempfile, time, urllib.request, zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HOME = ROOT / "target" / "slang"
# The Slang project's own Python package carries the compiler as a library, with its headers. (Apache-2.0 with the LLVM exception;
# only used while shaders are made, nothing of it is in the image.)
VERSION, PACKAGE = "2026.12", "slangpy 0.43.1"
WHEELS = {
    "x86_64": ("https://files.pythonhosted.org/packages/12/0c/de6343148331239e776243634967a69eb6e6dee9f585f9d06113a214e3c4/slangpy-0.43.1-cp313-cp313-manylinux_2_34_x86_64.whl",
               "fa77917ca086473a9067649644dbea4b2b036882fb3d8c9482a1cc7d213ff264"),
    "aarch64": ("https://files.pythonhosted.org/packages/5b/9e/6b2ce89951cd973a3bd8a402f4a5a152303f0b72b8c7f8572410617d2ee7/slangpy-0.43.1-cp313-cp313-manylinux_2_34_aarch64.whl",
                "e5fdf12f8469622bdd93471edf89c89a8d7f681129f31704ccbacb91bcd4c31d"),
}
WANTED = (f"libslang-compiler.so.0.{VERSION}", f"libslang-glslang-{VERSION}.so", "slang.h", "slang-deprecated.h", "slang-image-format-defs.h", "slang-user-config.h")
# SPIR-V 1.3 is what every Vulkan 1.1 device takes; nothing in it names the machine or the place it was made at.
OPTIONS = ("-target", "spirv", "-profile", "spirv_1_3", "-emit-spirv-directly", "-O2", "-g0", "-warnings-as-errors", "all")
# As `SlangStage` counts them.
STAGES = {1: ("vertex", "vert"), 5: ("fragment", "frag"), 6: ("compute", "comp")}


class Wrong(Exception):
    pass


def sha(data):
    return hashlib.sha256(data).hexdigest()


def fetch(url, digest):
    HOME.mkdir(parents=True, exist_ok=True)
    kept = HOME / url.rsplit("/", 1)[1]
    if kept.exists() and sha(kept.read_bytes()) == digest:
        return kept
    print(f"fetching Slang {VERSION} ({PACKAGE})", file=sys.stderr)
    for left in (2, 1, 0):
        try:
            with urllib.request.urlopen(url, timeout=120) as answer:
                data = answer.read()
            break
        except OSError as e:
            if not left:
                raise Wrong(f"the compiler could not be fetched: {e}") from e
            time.sleep(5)
    if sha(data) != digest:
        raise Wrong("what came is not the compiler that was asked for: its SHA-256 differs")
    part = kept.with_suffix(".part")
    part.write_bytes(data)
    part.replace(kept)
    return kept


def compiler():
    """The program, and what it is made of in one number."""
    machine = platform.machine()
    if machine not in WHEELS or sys.platform != "linux":
        raise Wrong(f"there is no Slang written down here for {sys.platform} on {machine}")
    url, digest = WHEELS[machine]
    source = ROOT / "tools" / "slang" / "slangc.cpp"
    of = sha((digest + sha(source.read_bytes())).encode())
    place = HOME / of[:16]
    program = place / "slangc"
    if program.exists():
        return program, of
    wheel = fetch(url, digest)
    HOME.mkdir(parents=True, exist_ok=True)
    made = Path(tempfile.mkdtemp(prefix="making-", dir=HOME))
    try:
        with zipfile.ZipFile(wheel) as z:
            # (By its last name: where in the package something lies does not matter, and no name can lead out of the folder.)
            names = {n.rsplit("/", 1)[-1]: n for n in z.namelist()}
            for w in WANTED:
                if w not in names:
                    raise Wrong(f"the package has no {w}")
                (made / w).write_bytes(z.read(names[w]))
        (made / "libslang-compiler.so").symlink_to(WANTED[0])
        subprocess.run([os.environ.get("CXX", "c++"), "-O1", "-std=c++17", "-Wno-deprecated-declarations", "-I", made, source, "-o", made / "slangc",
                        "-L", made, "-lslang-compiler", "-Wl,-rpath,$ORIGIN"], check=True)
        said = subprocess.run([made / "slangc", "-version"], check=True, capture_output=True, text=True).stdout.strip()
        if said != VERSION:
            raise Wrong(f"the compiler says it is {said}, not {VERSION}")
        try:
            made.rename(place)
        except OSError:
            # Another run was faster.
            if not program.exists():
                raise
    finally:
        shutil.rmtree(made, ignore_errors=True)
    return program, of


def call(program, *args):
    done = subprocess.run([program, *args], capture_output=True, text=True, cwd=ROOT)
    if done.returncode:
        raise Wrong((done.stderr + done.stdout).strip() or f"the compiler ended with {done.returncode}")
    return done.stdout


def shown(path):
    try:
        return str(path.relative_to(ROOT))
    except ValueError:
        return str(path)


def make(program, of, source, whole):
    """The modules of a file: name and bytes. Made only if the file, one it reads, the compiler or the way it is called changed."""
    name = shown(source)
    key = sha("\0".join([of, name, str(whole), *OPTIONS]).encode())
    kept = HOME / "made" / key[:32]
    try:
        lines = (kept / "used").read_text().splitlines()
        if lines and all(sha((ROOT / path).read_bytes()) == digest for digest, path in (l.split(" ", 1) for l in lines)):
            return [(m.name, m.read_bytes()) for m in sorted(kept.glob("*.spv"))]
    except (OSError, ValueError):
        pass
    entries = [l.split(" ", 1) for l in call(program, "-list-entries", name, *OPTIONS).splitlines()]
    entries = [(int(stage), entry) for stage, entry in entries]
    if not entries:
        raise Wrong(f'{name}: no shader in it ([shader("compute")] and so on say which functions are)')
    for stage, entry in entries:
        if stage not in STAGES:
            raise Wrong(f"{name}: {entry} is for a stage that AGX has not")
    if whole:
        jobs = [(f"{source.stem}.spv", ["-fvk-use-entrypoint-name"])]
    else:
        same = [stage for stage, _ in entries]
        jobs = [(f"{source.stem}{'' if same.count(stage) == 1 else '-' + entry}.{STAGES[stage][1]}.spv", ["-entry", entry, "-stage", STAGES[stage][0]]) for stage, entry in entries]
    made, used = [], {name}
    with tempfile.TemporaryDirectory(dir=HOME) as there:
        for out, more in jobs:
            call(program, "-used", f"{there}/used", name, *OPTIONS, *more, "-o", f"{there}/{out}")
            made.append((out, Path(there, out).read_bytes()))
            used.update(l for l in Path(there, "used").read_text().splitlines() if l and (ROOT / l).is_file())
    fresh = Path(tempfile.mkdtemp(prefix="making-", dir=HOME))
    for out, data in made:
        (fresh / out).write_bytes(data)
    (fresh / "used").write_text("".join(f"{sha((ROOT / u).read_bytes())} {u}\n" for u in sorted(used)))
    kept.parent.mkdir(exist_ok=True)
    shutil.rmtree(kept, ignore_errors=True)
    try:
        fresh.rename(kept)
    except OSError:
        shutil.rmtree(fresh, ignore_errors=True)
    return sorted(made)


def main():
    args = sys.argv[1:]
    flags = {a for a in args if a.startswith("-")}
    if flags - {"--check", "--whole", "--quiet"}:
        sys.exit(__doc__.strip() if flags & {"-h", "--help"} else f"slang.py: unknown: {' '.join(sorted(flags))}")
    files = [Path(a).resolve() for a in args if not a.startswith("-")] or sorted((ROOT / "gfx" / "shaders").glob("*.slang"))
    program, of = compiler()
    bad = 0

    def one(source):
        try:
            return source, make(program, of, source, "--whole" in flags), None
        except (Wrong, OSError) as e:
            return source, [], e

    with concurrent.futures.ThreadPoolExecutor(os.cpu_count() or 1) as pool:
        for source, made, wrong in pool.map(one, files):
            if wrong:
                print(wrong, file=sys.stderr)
                bad += 1
            for name, data in made:
                to = source.with_name(name)
                if "--check" in flags:
                    if not to.exists() or to.read_bytes() != data:
                        print(f"{shown(to)} is not what {source.name} gives: run scripts/slang.py", file=sys.stderr)
                        bad += 1
                else:
                    to.write_bytes(data)
                if "--quiet" not in flags:
                    print(f"{shown(to)} {len(data)} bytes")
    return 1 if bad else 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Wrong as e:
        sys.exit(f"slang.py: {e}")
