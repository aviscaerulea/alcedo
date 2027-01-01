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
    command = "Start-Process $env:ALCEDO_DRIVES_PROGRAM -ArgumentList $env:ALCEDO_DRIVES_ARGUMENTS -Verb RunAs -WindowStyle Hidden -Wait"
    environment = os.environ | {"ALCEDO_DRIVES_PROGRAM": str(PROGRAM), "ALCEDO_DRIVES_ARGUMENTS": subprocess.list2cmdline([str(work), str(report)])}
    subprocess.run(["pwsh", "-NoProfile", "-Command", command], env=environment, check=True)
    result = report.read_text(encoding="utf-8")
    print(result)
finally:
    shutil.rmtree(work, ignore_errors=True)
sys.exit("NG" in result)
