"""Writes app/windows/libraries.txt: the licences of all libraries in RaRix, for the installer.

Run it after the dependencies change: python scripts/licenses.py
"""
import json, pathlib, re, subprocess

root = pathlib.Path(__file__).resolve().parent.parent
run = lambda *a: subprocess.run(["cargo", *a], cwd=root, check=True, capture_output=True, encoding="utf-8").stdout
target = "x86_64-pc-windows-msvc"
used = set()
for package in ("rarix", "rarix-shell"):
    for line in run("tree", "--locked", "-p", package, "--target", target, "-e", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}").splitlines():
        name, version = line.split()[:2]
        used.add((name, version.lstrip("v")))
texts, missing = {}, []
for p in json.loads(run("metadata", "--locked", "--format-version", "1", "--filter-platform", target))["packages"]:
    if (p["name"], p["version"]) not in used or p["source"] is None:
        continue
    folder = pathlib.Path(p["manifest_path"]).parent
    files = [f for f in sorted(folder.rglob("*")) if f.is_file() and len(f.relative_to(folder).parts) < 4
             and re.match(r"(licen[sc]e|copying|copyright|notice|unlicense)([-._].*)?$", f.name, re.I) and f.suffix.lower() not in (".rs", ".py", ".html", ".js")]
    label = f"{p['name']} {p['version']} ({p['license'] or 'see below'})"
    if not files:
        missing.append(f"{label}, by {', '.join(p['authors']) or 'its authors'}: {p['repository'] or 'https://crates.io/crates/' + p['name']}")
    for f in files:
        text = "\n".join(x.rstrip() for x in f.read_text("utf-8", "replace").splitlines()).strip()
        labels = texts.setdefault(re.sub(r"\s+", " ", text), (text, []))[1]
        if label not in labels:
            labels.append(label)
line = "=" * 80
out = ["RaRix contains these libraries. Each is under its own licence, below the names it belongs to.", ""]
if missing:
    out += [line, "These carry no licence text of their own. The licence is the one named; where it is MIT or", "Apache-2.0, the text is the standard one, found below.", "", *sorted(missing), ""]
for text, labels in sorted(texts.values(), key=lambda t: t[1]):
    out += [line, *sorted(labels), line, "", text, ""]
(root / "app/windows/libraries.txt").write_text("\n".join(out), "utf-8", newline="\n")
print(len(used), "packages,", len(texts), "texts,", len(missing), "without a text")
