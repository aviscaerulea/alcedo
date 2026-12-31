#!/usr/bin/env python3
# vim: set ft=python ff=unix fenc=utf-8 ts=4 sw=4 sts=4 et :
# /// script
# requires-python = ">=3.12"
# ///
#
# ==================================================
# 実物の NTFS ドライブでの、索引の更新の確認
# examples/drives.rs を、UAC の承認を受けて実行する。一時フォルダーの中だけにファイルを作る。
#
# 引数:
#   sys.argv[1]: 検査するドライブにある、作業用のフォルダーを作る場所
# ==================================================

import os
import shutil
import subprocess
import sys
from pathlib import Path

PROGRAM = Path(__file__).parent.parent / "target" / "release" / "examples" / "drives.exe"

work = Path(sys.argv[1]).resolve() / f"alcedo-drives-{os.getpid()}"
work.mkdir()
try:
    report = work / "report.txt"
    inner = subprocess.list2cmdline([str(work), str(report)]).replace("'", "''")
    command = f"Start-Process '{PROGRAM}' -ArgumentList '{inner}' -Verb RunAs -WindowStyle Hidden -Wait"
    subprocess.run(["pwsh", "-NoProfile", "-Command", command], check=True)
    result = report.read_text(encoding="utf-8")
    print(result)
finally:
    shutil.rmtree(work, ignore_errors=True)
sys.exit("NG" in result)
