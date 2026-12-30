#!/usr/bin/env bash
# Mac и Windows дописывают себя в выпуск по очереди, в любом порядке. Итог обязан
# быть одним и тем же, без потерянных и задвоенных записей: по этим файлам люди
# скачивают программу и получают обновления.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
base=https://example.test/v1.2.3

mkdir "$tmp/linux" "$tmp/built"
printf deb > "$tmp/linux/Darwaza_1.2.3_amd64.deb"
printf app > "$tmp/linux/Darwaza_1.2.3_amd64.AppImage"
printf sig-linux > "$tmp/linux/Darwaza_1.2.3_amd64.AppImage.sig"
RELEASED_AT=2026-01-01T00:00:00Z BUNDLE_DIR="$tmp/linux" \
  ./scripts/release-manifest.sh 1.2.3 "$base" "$tmp/start" > /dev/null
for f in Darwaza_1.2.3_universal.dmg Darwaza_1.2.3_universal.app.tar.gz \
         Darwaza_1.2.3_universal.app.tar.gz.sig Darwaza_1.2.3_x64_en-US.msi \
         Darwaza_1.2.3_x64-setup.exe Darwaza_1.2.3_x64-setup.exe.sig; do
  printf '%s' "$f" > "$tmp/built/$f"
done

add() { python3 scripts/release-add-platform.py "$1" v1.2.3 "$base" "$2" > /dev/null; }
for name in a b; do mkdir "$tmp/$name"; cp "$tmp/start/"* "$tmp/built/"* "$tmp/$name/"; done
add macos "$tmp/a"; add windows "$tmp/a"
# Другой порядок и повтор: сборку перезапускают, когда она сорвалась.
add windows "$tmp/b"; add macos "$tmp/b"; add windows "$tmp/b"

python3 - "$tmp" <<'PY'
import json, sys
for name in ("releases.json", "latest.json"):
    a, b = (json.load(open(f"{sys.argv[1]}/{n}/{name}")) for n in "ab")
    assert a == b, f"{name} зависит от порядка сборок"
PY
diff <(sort "$tmp/a/SHA256SUMS") <(sort "$tmp/b/SHA256SUMS")
(cd "$tmp/a" && sha256sum --quiet -c SHA256SUMS)

python3 - "$tmp/a" <<'PY'
import json, sys
root = sys.argv[1]
releases, latest = (json.load(open(f"{root}/{n}.json")) for n in ("releases", "latest"))
assert [a["kind"] for a in releases["assets"]] == ["deb", "AppImage", "msi", "exe", "dmg"], releases
assert set(latest["platforms"]) == {"linux-x86_64", "windows-x86_64", "darwin-aarch64", "darwin-x86_64"}, latest
assert latest["platforms"]["linux-x86_64"]["signature"] == "sig-linux"
assert latest["platforms"]["windows-x86_64"]["url"].endswith("_x64-setup.exe")
assert len(open(f"{root}/SHA256SUMS").read().splitlines()) == 6
PY

# Без списка выпуска скрипт обязан остановиться, а не начать список заново.
rm "$tmp/a/releases.json"
if add windows "$tmp/a" 2> /dev/null; then
  echo "ОШИБКА: список выпуска создан заново, записи других систем пропали бы" >&2
  exit 1
fi
echo "Дополнение выпуска: порядок и повторы ничего не теряют"
