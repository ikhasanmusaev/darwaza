#!/usr/bin/env python3
"""Собирает THIRD-PARTY-LICENSES.txt: лицензии всего чужого, что входит в Darwaza.

    scripts/third-party-licenses.py          — собрать файл заново
    scripts/third-party-licenses.py --check  — файл отвечает нынешним зависимостям?

Файл лежит в репозитории и встраивается в программу («Настройки → О программе →
Лицензии»). Собирать его при каждой сборке незачем: он меняется только вместе с
зависимостями. Чтобы его не забыли, в начале записан отпечаток обоих файлов
блокировки, и `--check` в пайплайне отказывает, если они разошлись.

Для сборки нужны cargo и установленный node_modules (`pnpm install`), для
`--check` — ничего, кроме Python.
"""

import hashlib
import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "THIRD-PARTY-LICENSES.txt"
CARGO_LOCK = ROOT / "src-tauri" / "Cargo.lock"
PNPM_LOCK = ROOT / "pnpm-lock.yaml"
FONTS = {
    "IBM Plex Sans": ROOT / "public/fonts/IBM-Plex-Sans-OFL.txt",
    "JetBrains Mono": ROOT / "public/fonts/JetBrains-Mono-OFL.txt",
}
MARK = "Dependencies fingerprint: "
# По этой строке окно программы делит файл на части (LicensesDialog.vue).
RULE = "=" * 80
LICENSE_FILE = re.compile(r"^(licen[sc]e|copying|copyright|notice|unlicense)", re.I)
# Исходники с похожим именем (license.rs, license.js) — не тексты лицензий.
CODE_FILE = re.compile(r"\.(rs|js|ts|json|toml|html|py|sh)$", re.I)


def fingerprint() -> str:
    """Отпечаток чужих зависимостей. Своя версия в него не входит: иначе файл
    пришлось бы собирать заново на каждый выпуск."""
    lock = tomllib.loads(CARGO_LOCK.read_text(encoding="utf-8"))
    crates = sorted(f"{p['name']} {p['version']}" for p in lock["package"] if "source" in p)
    npm = PNPM_LOCK.read_text(encoding="utf-8")
    return hashlib.sha256(("\n".join(crates) + "\n" + npm).encode()).hexdigest()


def run_json(*cmd: str):
    done = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, encoding="utf-8")
    if done.returncode != 0:
        sys.exit(f"ОШИБКА: {' '.join(cmd)}\n{done.stderr}")
    return json.loads(done.stdout)


def license_texts(folder: Path, named: str | None = None) -> list[str]:
    files = {f for f in folder.iterdir() if LICENSE_FILE.match(f.name) and not CODE_FILE.search(f.name)}
    # Каталог LICENSES/ (соглашение REUSE) — тоже тексты.
    for f in [f for f in files if f.is_dir()]:
        files.remove(f)
        files.update(x for x in f.iterdir() if x.is_file())
    if named and (folder / named).is_file():
        files.add(folder / named)
    texts = []
    for f in sorted(files):
        text = f.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip("\n")
        if text.strip():
            texts.append("\n".join(line.rstrip() for line in text.split("\n")))
    return texts


def rust_packages() -> list[dict]:
    meta = run_json("cargo", "metadata", "--locked", "--format-version", "1",
                    "--manifest-path", str(ROOT / "src-tauri/Cargo.toml"))
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    # Только то, что попадает в программу: зависимости тестов и сборочных
    # скриптов не распространяются. Все системы сразу — файл один на всех.
    seen, queue = set(), list(meta["workspace_members"])
    while queue:
        current = queue.pop()
        if current in seen:
            continue
        seen.add(current)
        queue += [d["pkg"] for d in nodes[current]["deps"]
                  if any(k["kind"] is None for k in d["dep_kinds"])]
    out = []
    for pid in seen - set(meta["workspace_members"]):
        p = packages[pid]
        out.append({
            "name": p["name"], "version": p["version"], "license": p["license"],
            "authors": p["authors"], "url": f"https://crates.io/crates/{p['name']}/{p['version']}",
            "texts": license_texts(Path(p["manifest_path"]).parent, p["license_file"]),
        })
    return out


def npm_packages() -> list[dict]:
    out = []
    for group in run_json("pnpm", "licenses", "list", "--prod", "--json").values():
        for p in group:
            for path in p["paths"]:
                own = json.loads((Path(path) / "package.json").read_text(encoding="utf-8"))
                author = own.get("author")
                if isinstance(author, dict):
                    author = author.get("name")
                out.append({
                    "name": own["name"], "version": own["version"], "license": p["license"],
                    "authors": [author] if author else [],
                    "url": f"https://www.npmjs.com/package/{own['name']}/v/{own['version']}",
                    "texts": license_texts(Path(path)),
                })
    return out


def render(rust: list[dict], npm: list[dict]) -> str:
    fonts = [{"name": name, "version": "", "license": "OFL-1.1", "authors": [], "url": "",
              "texts": [path.read_text(encoding="utf-8").strip("\n")]} for name, path in FONTS.items()]
    numbers: dict[str, int] = {}
    users: dict[int, list[str]] = {}
    listing, silent = [], []
    for title, group in (("Rust crates", rust), ("JavaScript packages", npm), ("Fonts", fonts)):
        unique = {(p["name"], p["version"]): p for p in group}
        listing += ["", f"{title} ({len(unique)})", ""]
        for _, p in sorted(unique.items()):
            label = f"{p['name']} {p['version']}".strip()
            if not p["license"] and not p["texts"]:
                sys.exit(f"ОШИБКА: у {label} нет ни названия лицензии, ни её текста — разберитесь руками")
            refs = []
            for text in p["texts"]:
                n = numbers.setdefault(text, len(numbers) + 1)
                users.setdefault(n, []).append(label)
                refs.append(f"[{n}]")
            line = f"  {label} — {p['license'] or 'see the text'}"
            listing.append(f"{line} {' '.join(refs)}".rstrip())
            if not refs:
                silent += ["", f"  {label} — {p['license']}"]
                silent += [f"    Authors: {', '.join(p['authors'])}"] if p["authors"] else []
                silent.append(f"    {p['url']}")
    head = [
        "Third-party software in Darwaza",
        "",
        "Darwaza itself is licensed under GPL-3.0-or-later (see the LICENSE file).",
        "It includes the libraries and fonts listed below, each under its own licence.",
        "The numbers in brackets refer to the licence texts that follow the list.",
        "Source code of every library: https://crates.io and https://www.npmjs.com, by name and version.",
        "",
        "This file is generated by scripts/third-party-licenses.py; do not edit it by hand.",
        MARK + fingerprint(),
    ]
    parts = ["\n".join(head + listing)]
    if silent:
        parts.append("\n".join([
            "Packages that ship no licence text of their own",
            "",
            "They name their licence; the standard texts are at https://spdx.org/licenses/.",
        ] + silent))
    for text, n in numbers.items():
        # Своя черта внутри текста не должна делить его на части.
        safe = "\n".join("-" * 80 if line == RULE else line for line in text.split("\n"))
        parts.append(f"[{n}] {', '.join(sorted(set(users[n])))}\n\n{safe}")
    return f"\n\n{RULE}\n\n".join(parts) + "\n"


def check() -> None:
    if not OUT.is_file():
        sys.exit(f"ОШИБКА: нет файла {OUT.name} — соберите: scripts/third-party-licenses.py")
    if MARK + fingerprint() not in OUT.read_text(encoding="utf-8").split("\n"):
        sys.exit(f"ОШИБКА: зависимости изменились, а {OUT.name} — нет. "
                 "Соберите заново: scripts/third-party-licenses.py")
    print(f"{OUT.name} отвечает зависимостям")


def main() -> None:
    if sys.argv[1:] == ["--check"]:
        check()
    elif not sys.argv[1:]:
        rust, npm = rust_packages(), npm_packages()
        OUT.write_text(render(rust, npm), encoding="utf-8")
        print(f"{OUT.name}: Rust — {len(rust)}, JavaScript — {len(npm)}, {OUT.stat().st_size // 1024} КБ")
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
