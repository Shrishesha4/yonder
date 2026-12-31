"""Prints the licences of everything that ends up inside the released program. Arguments: the target it is built for, and
for another program than Yonder its folder, its name and what else cargo has to know."""
import glob, json, os, subprocess, sys

root, name = os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "yonder"
if len(sys.argv) > 2:
    root, name = sys.argv[2:4]
command = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", sys.argv[1], *sys.argv[4:]]
meta = json.loads(subprocess.check_output(command, cwd=root))
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

# Follow normal dependencies only: build tools and test helpers aren't in the program.
used, todo = set(), [i for i, p in packages.items() if p["name"] == name]
while todo:
    i = todo.pop()
    if i not in used:
        used.add(i)
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]

found = []  # name, version, licence, where, folder
for i in used:
    p = packages[i]
    if p["source"] or name != "yonder":
        where = p["repository"] or f"https://crates.io/crates/{p['name']}"
        found.append((p["name"], p["version"], p["license"], where, os.path.dirname(p["manifest_path"])))
found.sort(key=lambda f: f[0].lower())

texts = {}  # licence text -> who uses it
missing = []
names = ("licen", "copying", "notice", "unlicense", "copyright")
for name, version, _, _, folder in found:
    files = sorted(f for f in glob.glob(folder + "/*") if os.path.isfile(f) and os.path.basename(f).lower().startswith(names))
    if not files:
        missing.append(f"{name} {version}")
    for f in files:
        texts.setdefault(open(f, encoding="utf-8", errors="replace").read().strip(), []).append(f"{name} {version}")

print(f"{name[0].upper() + name[1:]} is made with the software below. Each part keeps its own licence.")
print("Parts under the Mozilla Public License, such as nucleo, are used unchanged. Their source is at the address given.\n")
for name, version, licence, where, _ in found:
    print(f"{name} {version}\n    {licence}\n    {where}")
if missing:
    print("\nThese are published without a licence file. Their licence is the one named above:\n    " + ", ".join(missing))
for text, users in sorted(texts.items(), key=lambda t: t[1]):
    print("\n" + "=" * 100 + "\n" + ", ".join(sorted(set(users))) + "\n" + "=" * 100 + "\n\n" + text)
