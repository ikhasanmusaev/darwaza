#!/usr/bin/env python3
"""Миграции внутри собранной программы те же, что у уже установленных.

sqlx кладёт в программу контрольную сумму каждого файла миграции и сверяет её с
записанной в базе. Сумма считается по байтам, поэтому другие переводы строк —
это другая сумма, и программа откажется открыть базу пользователя.

Все выпуски для Windows собраны с CRLF (git на машине сборки меняет переводы
строк), для Linux и Mac — с LF. Менять это нельзя ни там, ни там.

Использование: check-binary-migrations.py ПРОГРАММА lf|crlf
"""
import hashlib
import pathlib
import sys


def main() -> None:
    if len(sys.argv) != 3 or sys.argv[2] not in ("lf", "crlf"):
        sys.exit(__doc__)
    binary = pathlib.Path(sys.argv[1]).read_bytes()
    folder = pathlib.Path(__file__).resolve().parent.parent / "src-tauri" / "migrations"
    files = sorted(folder.glob("*.sql"))
    if not files:
        sys.exit(f"ОШИБКА: в {folder} нет миграций")
    wrong = []
    for path in files:
        text = path.read_bytes().replace(b"\r\n", b"\n")
        if sys.argv[2] == "crlf":
            text = text.replace(b"\n", b"\r\n")
        if hashlib.sha384(text).digest() not in binary:
            wrong.append(path.name)
    if wrong:
        sys.exit(f"ОШИБКА: не те переводы строк ({sys.argv[2]}) или файлы изменены: {', '.join(wrong)}.\n"
                 "С такой сборкой программа не откроет базу у тех, кто обновится.")
    print(f"Миграции в программе верны: {len(files)}, {sys.argv[2]}")


if __name__ == "__main__":
    main()
