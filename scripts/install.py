#!/usr/bin/env python3
# vim: set ft=python ff=unix fenc=utf-8 ts=4 sw=4 sts=4 et :
# /// script
# requires-python = ">=3.12"
# ///
#
# ==================================================
# rapiq の導入と取り外し
# 管理者権限の要る処理は、UAC の承認を 1 回受けた別のプロセスでまとめて行う。
#
# 引数:
#   sys.argv[1]: install（導入と更新）か uninstall（取り外し）
# ==================================================

import ctypes
import os
import shutil
import subprocess
import sys
import tempfile
import time
import traceback
import winreg
from pathlib import Path
from xml.sax.saxutils import escape

NAME = "rapiq"
BUILT = Path(__file__).parent.parent / "target" / "release"
PROGRAMS = ["rapiq.exe", "rapiq-indexer.exe", "rapiq-cli.exe"]
FOLDER = Path(os.environ["ProgramFiles"]) / NAME
DATA = Path(os.environ["LOCALAPPDATA"]) / NAME
RUN = r"Software\Microsoft\Windows\CurrentVersion\Run"
TASK = """<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT10M</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>
      <Arguments>{pipe}</Arguments>
    </Exec>
  </Actions>
</Task>
"""


def elevate(action, user):
    """管理者権限のプロセスでの、処理の実行と待機"""
    with tempfile.TemporaryDirectory(prefix="rapiq-") as folder:
        report = Path(folder) / "error.txt"
        report.touch()
        words = [str(Path(__file__).resolve()), action, user, str(report)]
        inner = subprocess.list2cmdline(words).replace("'", "''")
        command = f"exit (Start-Process '{sys.executable}' -ArgumentList '{inner}' -Verb RunAs -WindowStyle Hidden -Wait -PassThru).ExitCode"
        code = subprocess.run(["pwsh", "-NoProfile", "-Command", command], check=False).returncode
        if code:
            sys.exit(report.read_text(encoding="utf-8") or "管理者としての実行が承認されなかった")


def retry(act):
    """動いている索引役が終わるまでの、ファイル操作のやり直し"""
    for _ in range(20):
        try:
            return act()
        except PermissionError:
            time.sleep(0.5)
    return act()


def place(user):
    """プログラムの配置と、索引役のタスクの登録"""
    FOLDER.mkdir(exist_ok=True)
    for program in PROGRAMS:
        retry(lambda program=program: shutil.copyfile(BUILT / program, FOLDER / program))
    command = escape(str(FOLDER / "rapiq-indexer.exe"))
    with tempfile.TemporaryDirectory(prefix="rapiq-") as folder:
        task = Path(folder) / "task.xml"
        task.write_text(TASK.format(user=escape(user), command=command, pipe=rf"\\.\pipe\{NAME}"), encoding="utf-16")
        run(["schtasks", "/create", "/tn", NAME, "/xml", str(task), "/f"])


def clear(_user):
    """プログラムと、索引役のタスクの削除"""
    if subprocess.run(["schtasks", "/query", "/tn", NAME], capture_output=True, check=False).returncode == 0:
        run(["schtasks", "/delete", "/tn", NAME, "/f"])
    for program in PROGRAMS:
        retry(lambda program=program: (FOLDER / program).unlink(missing_ok=True))
    if FOLDER.exists():
        FOLDER.rmdir()


def run(command):
    """コマンドの実行。失敗した場合は、出力を添えて止める"""
    result = subprocess.run(command, capture_output=True, text=True, errors="replace", check=False)
    if result.returncode:
        raise RuntimeError(f"{command[0]}：{result.stderr or result.stdout}")


def quit_running():
    """動いている rapiq の終了"""
    program = next((folder / "rapiq.exe" for folder in (FOLDER, BUILT) if (folder / "rapiq.exe").exists()), None)
    if program:
        subprocess.run([str(program), "--quit"], check=True, timeout=60)


def install():
    """導入と更新"""
    is_new = not (FOLDER / "rapiq.exe").exists()
    quit_running()
    elevate("place", f"{os.environ['USERDOMAIN']}\\{os.environ['USERNAME']}")
    if is_new:
        with winreg.CreateKey(winreg.HKEY_CURRENT_USER, RUN) as key:
            winreg.SetValueEx(key, NAME, 0, winreg.REG_SZ, f'"{FOLDER / "rapiq.exe"}"')
    subprocess.Popen([str(FOLDER / "rapiq.exe")], cwd=FOLDER)
    print(f"{FOLDER} に導入し、起動した")


def uninstall():
    """取り外し"""
    quit_running()
    elevate("clear", "-")
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, RUN) as key:
        if any(winreg.EnumValue(key, at)[0] == NAME for at in range(winreg.QueryInfoKey(key)[1])):
            winreg.DeleteValue(key, NAME)
    if DATA.exists():
        shutil.rmtree(DATA)
    print("取り外した")


def main():
    """引数に応じた処理"""
    match sys.argv[1:]:
        case ["install"]:
            install()
        case ["uninstall"]:
            uninstall()
        case [("place" | "clear") as action, user, report] if ctypes.windll.shell32.IsUserAnAdmin():
            try:
                {"place": place, "clear": clear}[action](user)
            except Exception:
                Path(report).write_text(traceback.format_exc(), encoding="utf-8")
                sys.exit(1)
        case _:
            sys.exit("使い方：install.py install | uninstall")


if __name__ == "__main__":
    main()
