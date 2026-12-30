#!/usr/bin/env python3
"""Добавить сборку macOS или Windows в файлы уже вышедшего выпуска.

Linux собирает GitLab и сам делает releases.json, latest.json и SHA256SUMS.
macOS и Windows собираются отдельно, на GitHub, и позже. Этот скрипт дописывает
их записи в те же три файла: витрина и обновления читают ровно по одному файлу,
и склеивать их им незачем.

Использование:
  release-add-platform.py macos|windows ВЕРСИЯ БАЗОВЫЙ_URL КАТАЛОГ

В КАТАЛОГЕ лежат три файла выпуска и сборка этой системы. Нет файла выпуска —
ошибка: созданный заново, он стёр бы записи остальных систем. Повторный запуск
заменяет прежние записи своей системы, а не дублирует их.
"""
import hashlib
import json
import pathlib
import sys
from urllib.parse import quote

# installers — что скачивает человек; update — чем обновляется программа, рядом
# лежит его подпись .sig; targets — как программа называет свою систему.
PLATFORMS = {
    "macos": {
        "installers": {"dmg": "Darwaza_{v}_universal.dmg"},
        "update": "Darwaza_{v}_universal.app.tar.gz",
        # Сборка одна на оба процессора, поэтому обе записи ведут на один архив.
        "targets": ("darwin-aarch64", "darwin-x86_64"),
    },
    "windows": {
        "installers": {"msi": "Darwaza_{v}_x64_en-US.msi", "exe": "Darwaza_{v}_x64-setup.exe"},
        "update": "Darwaza_{v}_x64-setup.exe",
        "targets": ("windows-x86_64",),
    },
}
# Порядок на витрине. Тот же, что в release-manifest.sh.
ORDER = ["deb", "rpm", "AppImage", "msi", "exe", "dmg"]


def sha256(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def write_json(path: pathlib.Path, data: dict) -> None:
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def main() -> None:
    if len(sys.argv) != 5 or sys.argv[1] not in PLATFORMS:
        sys.exit(__doc__)
    platform = sys.argv[1]
    version = sys.argv[2].removeprefix("v")
    base = sys.argv[3].rstrip("/")
    root = pathlib.Path(sys.argv[4])
    spec = PLATFORMS[platform]

    installers = {kind: root / name.format(v=version) for kind, name in spec["installers"].items()}
    update = root / spec["update"].format(v=version)
    sig = root / f"{update.name}.sig"
    sums_path, rel_path, latest_path = (
        root / name for name in ("SHA256SUMS", "releases.json", "latest.json"))
    for p in (*installers.values(), update, sig, sums_path, rel_path, latest_path):
        if not p.is_file():
            sys.exit(f"ОШИБКА: нет {p}")

    releases = json.loads(rel_path.read_text(encoding="utf-8"))
    latest = json.loads(latest_path.read_text(encoding="utf-8"))
    for name, data in (("releases.json", releases), ("latest.json", latest)):
        if data.get("version") != version:
            sys.exit(f"ОШИБКА: {name} от версии {data.get('version')}, а сборка {version}")

    # Установщик Windows и есть файл обновления: сумму пишем один раз.
    sums = {p.name: sha256(p) for p in dict.fromkeys((*installers.values(), update))}

    # SHA256SUMS: строки своей системы заменяем, остальные не трогаем.
    lines = [line for line in sums_path.read_text(encoding="utf-8").splitlines()
             if line.split(maxsplit=1)[1:] and line.split(maxsplit=1)[1].lstrip("*") not in sums]
    lines += [f"{digest}  {name}" for name, digest in sums.items()]
    sums_path.write_text("\n".join(lines) + "\n", encoding="utf-8")

    # releases.json — для витрины: файлы, которые ставит человек.
    assets = [a for a in releases["assets"] if a["platform"] != platform]
    assets += [{
        "platform": platform,
        "kind": kind,
        "url": f"{base}/{quote(p.name)}",
        "size": p.stat().st_size,
        "sha256": sums[p.name],
    } for kind, p in installers.items()]
    releases["assets"] = sorted(assets, key=lambda a: ORDER.index(a["kind"]))
    write_json(rel_path, releases)

    # latest.json — для обновлений.
    entry = {"signature": sig.read_text(encoding="utf-8").strip(), "url": f"{base}/{quote(update.name)}"}
    for target in spec["targets"]:
        latest["platforms"][target] = entry
    write_json(latest_path, latest)

    print(f"{platform} добавлен в выпуск {version}: {', '.join(sums)}")


if __name__ == "__main__":
    main()
