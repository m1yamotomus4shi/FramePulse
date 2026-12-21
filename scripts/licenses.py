"""Writes licenses/THIRD-PARTY-RUST.txt: every Rust library built into the app, with its licence text.
Run after changing dependencies:  python scripts/licenses.py"""
import json, pathlib, shutil, subprocess

root = pathlib.Path(__file__).resolve().parent.parent
cargo = shutil.which("cargo") or shutil.which("cargo.exe") or str(pathlib.Path.home() / ".cargo/bin/cargo")
wsl = lambda p: pathlib.Path("/mnt/" + p[0].lower() + p[2:].replace("\\", "/")) if p[1:3] == ":\\" and pathlib.Path("/mnt/c").exists() else pathlib.Path(p)
meta = json.loads(subprocess.check_output([cargo, "metadata", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-msvc"],
                                          cwd=root))
# Only what ends up in the exe: normal dependencies, followed from the app itself (no build or test tools).
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
seen, todo = set(), [meta["resolve"]["root"]]
while todo:
    for dep in nodes[todo.pop()]["deps"]:
        if dep["pkg"] not in seen and any(k["kind"] is None for k in dep["dep_kinds"]):
            seen.add(dep["pkg"])
            todo.append(dep["pkg"])

out, texts, bare = [], {}, []
for p in sorted((p for p in meta["packages"] if p["id"] in seen), key=lambda p: (p["name"], p["version"])):
    folder = wsl(p["manifest_path"]).parent
    files = sorted(f for f in folder.rglob("*") if f.is_file() and f.suffix not in (".rs", ".ttf")
                   and any(w in f.name.upper() for w in ("LICENSE", "LICENCE", "COPYING", "NOTICE", "OFL", "UFL")))
    name = f'{p["name"]} {p["version"]}'
    out.append(f'{name}  |  {p["license"]}  |  {p["repository"] or ""}')
    if not files:
        bare.append(f'{name}: {p["license"]}, by {", ".join(p["authors"]) or "its authors"}')
    for f in files:
        texts.setdefault(f.read_text(encoding="utf-8", errors="replace").strip(), []).append(name)

parts = ["RUST LIBRARIES BUILT INTO FRAMEPULSE", "\n".join(out)]
if bare:
    parts += ["LIBRARIES THAT PACKAGE NO LICENCE FILE (their licence is one of the texts below)", "\n".join(bare)]
parts += [f'{"=" * 70}\nUsed by: {", ".join(names)}\n\n{text}' for text, names in texts.items()]
(root / "licenses/THIRD-PARTY-RUST.txt").write_text("\n\n".join(parts) + "\n", encoding="utf-8")
print(f"{len(seen)} libraries, {len(texts)} licence texts, {len(bare)} without a file")
for line in bare:
    print("  ", line)
