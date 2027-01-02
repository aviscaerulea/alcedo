#!/usr/bin/env python3
# vim: set ft=python ff=unix fenc=utf-8 ts=4 sw=4 sts=4 et :
# /// script
# requires-python = ">=3.12"
# ///
#
# ==================================================
# alcedo の導入と取り外し
# 管理者権限の要る処理は、UAC の承認を 1 回受けた別のプロセスでまとめて行う。
#
# 引数:
#   sys.argv[1]: install（導入と更新）か uninstall（取り外し）
#   sys.argv[2]: install のとき、導入するプログラムのあるフォルダー
# ==================================================

import contextlib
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

NAME = "alcedo"
OLD_NAME = "rapiq"
PROGRAM_FILES = Path(os.environ["ProgramFiles"])
FOLDER = PROGRAM_FILES / NAME
DATA = Path(os.environ["LOCALAPPDATA"]) / OLD_NAME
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
OTHERS_TASKS = r"""
$ErrorActionPreference = 'Stop'
$me = [Security.Principal.WindowsIdentity]::GetCurrent()
$service = New-Object -ComObject Schedule.Service
$service.Connect()
foreach ($name in $env:ALCEDO_TASKS.Split('|')) {
    try { $owner = ([xml]$service.GetFolder('\').GetTask($name).Xml).Task.Principals.Principal.UserId }
    catch [IO.FileNotFoundException] { continue }
    catch [UnauthorizedAccessException] { $owner = '' }
    if ($owner -notin $me.User.Value, $me.Name) { $name }
}
exit 0
"""


def powershell(command, **variables):
    """Windows PowerShell でのコマンドの実行

    Windows PowerShell は、PowerShell 7 から PSModulePath を引き継ぐと別の版の部品を読んで失敗しうるため、除いて渡す。
    パスは引用符を含みうるため、コマンドの文字列に埋め込まず、環境変数で渡す。
    """
    environment = {name: value for name, value in os.environ.items() if name.upper() != "PSMODULEPATH"}
    words = ["powershell", "-NoProfile", "-Command", command]
    return subprocess.run(words, env=environment | variables, stdout=subprocess.PIPE, encoding="oem", check=False)


def others_tasks(*names):
    """別の利用者が登録したタスクの名前

    通常の権限では、別の利用者が登録したタスクを読めずに拒否されるため、拒否も別の利用者のものとして扱う。
    """
    result = powershell(OTHERS_TASKS, ALCEDO_TASKS="|".join(names))
    if result.returncode:
        sys.exit("索引役のタスクを登録した利用者を確かめられないため、何も変えずに終えた")
    return result.stdout.splitlines()


def refuse_others():
    """別の利用者が導入したものがあるときの中止"""
    if names := others_tasks(NAME, OLD_NAME):
        reason = f"別の利用者が導入した {'、'.join(names)} があるため、何も変えずに終えた"
        sys.exit(f"{reason}。1 台の PC で使えるのは 1 人だけのため、使うには、その利用者が先に取り外す必要がある")


def elevate(action, *values):
    """管理者権限のプロセスでの、処理の実行と待機"""
    with tempfile.TemporaryDirectory(prefix="alcedo-") as folder:
        report = Path(folder) / "error.txt"
        report.touch()
        words = [str(Path(__file__).resolve()), action, str(report), *values]
        command = "exit (Start-Process $env:ALCEDO_ELEVATE_PROGRAM -ArgumentList $env:ALCEDO_ELEVATE_ARGUMENTS -Verb RunAs -WindowStyle Hidden -Wait -PassThru).ExitCode"
        arguments = subprocess.list2cmdline(words)
        if powershell(command, ALCEDO_ELEVATE_PROGRAM=sys.executable, ALCEDO_ELEVATE_ARGUMENTS=arguments).returncode:
            sys.exit(report.read_text(encoding="utf-8") or "管理者としての実行が承認されなかった")


def retry(act):
    """動いている索引役が終わるまでの、ファイル操作のやり直し"""
    for _ in range(20):
        try:
            return act()
        except PermissionError:
            time.sleep(0.5)
    return act()


def programs(name):
    """その名前で導入するプログラムのファイル名"""
    return [f"{name}.exe", f"{name}-indexer.exe", f"{name}-cli.exe"]


def working(program):
    """置き換える前の、書きかけのファイル名"""
    return f"{program}.new"


def place(user, source):
    """プログラムの配置、索引役のタスクの登録、旧名で導入したものの削除"""
    FOLDER.mkdir(exist_ok=True)
    body, *others = programs(NAME)
    for program in others:
        retry(lambda program=program: shutil.copyfile(Path(source) / program, FOLDER / program))
    command = escape(str(FOLDER / "alcedo-indexer.exe"))
    with tempfile.TemporaryDirectory(prefix="alcedo-") as folder:
        task = Path(folder) / "task.xml"
        task.write_text(TASK.format(user=escape(user), command=command, pipe=rf"\\.\pipe\{NAME}"), encoding="utf-16")
        run(["schtasks", "/create", "/tn", NAME, "/xml", str(task), "/f"])
    # 本体の有無で導入済みかを判定するため、途中で失敗したときに書きかけが残らないよう、最後に、別名で書き終えてから置く。
    # 一時フォルダーで書くと、利用者が書き換えられるアクセス権を引き継ぎうるため、同じフォルダーで書く。
    half = FOLDER / working(body)
    try:
        retry(lambda: shutil.copyfile(Path(source) / body, half))
        retry(lambda: os.replace(half, FOLDER / body))
    finally:
        half.unlink(missing_ok=True)
    remove(OLD_NAME)


def clear():
    """旧名のものも含めた、導入したものの削除"""
    for name in (NAME, OLD_NAME):
        remove(name)


def remove(name):
    """プログラムと、索引役のタスクの削除"""
    if subprocess.run(["schtasks", "/query", "/tn", name], capture_output=True, check=False).returncode == 0:
        run(["schtasks", "/delete", "/tn", name, "/f"])
    folder = PROGRAM_FILES / name
    body, *others = programs(name)
    for program in [body, working(body), *others]:
        retry(lambda program=program: (folder / program).unlink(missing_ok=True))
    # 消した直後のファイルが、別の名前で一瞬だけ残ることがあるため、1 秒までやり直す。
    for _ in range(20):
        if not folder.exists():
            break
        with contextlib.suppress(OSError):
            folder.rmdir()
            break
        time.sleep(0.05)


def run(command):
    """コマンドの実行。失敗した場合は、出力を添えて止める"""
    result = subprocess.run(command, capture_output=True, encoding="oem", errors="replace", check=False)
    if result.returncode:
        raise RuntimeError(f"{command[0]}：{result.stderr or result.stdout}")


def installed():
    """導入済みの本体（旧名のものを含む）"""
    return [program for name in (NAME, OLD_NAME) if (program := PROGRAM_FILES / name / f"{name}.exe").exists()]


def quit_running(*others):
    """動いている alcedo の終了

    導入済みのものは旧名のものしか終了させられないことがあるため、`others` の本体でも、ほかの場所から動いているものを終了させる。
    """
    for program in [*installed(), *others]:
        subprocess.run([str(program), "--quit"], check=True, timeout=60)


def start(program):
    """導入した本体の、エクスプローラーを通した起動

    エクスプローラーは利用者の通常の権限で動くため、管理者の端末から実行しても、本体に管理者権限が渡らない。
    """
    desktop = "(New-Object -ComObject Shell.Application).Windows().Item([uint32]8)"
    command = f"{desktop}.Document.Application.ShellExecute($env:ALCEDO_START_PROGRAM, '', $env:USERPROFILE)"
    if powershell(command, ALCEDO_START_PROGRAM=str(program)).returncode:
        print(f"alcedo を起動できなかったため、エクスプローラーで開いて起動する必要がある：{program}", file=sys.stderr)


@contextlib.contextmanager
def stopped(*others):
    """動いている alcedo を終了させて行う処理。失敗した場合は、導入済みのものを起動し直す"""
    try:
        quit_running(*others)
        yield
    except BaseException:
        for program in installed()[:1]:
            start(program)
        raise


def tell_leftover(*names):
    """取り除いた後に残ったフォルダーの表示"""
    for folder in [PROGRAM_FILES / name for name in names]:
        if not folder.exists():
            continue
        if others := sorted(path.name for path in folder.iterdir()):
            print(f"{folder} に、alcedo が入れたもの以外があるため、残した：{'、'.join(others)}")
        else:
            print(f"{folder} はほかのプログラムが使っているため、空のまま残した")


def forget_startup(key, name):
    """自動起動の登録の削除"""
    if not any(winreg.EnumValue(key, at)[0] == name for at in range(winreg.QueryInfoKey(key)[1])):
        return False
    winreg.DeleteValue(key, name)
    return True


def install(source):
    """導入と更新"""
    if missing := [program for program in programs(NAME) if not (source / program).is_file()]:
        sys.exit(f"{source} に、導入するプログラムがない：{'、'.join(missing)}")
    refuse_others()
    is_new = not installed()
    with stopped(source / f"{NAME}.exe"):
        elevate("place", f"{os.environ['USERDOMAIN']}\\{os.environ['USERNAME']}", str(source))
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, RUN) as key:
        if forget_startup(key, OLD_NAME) or is_new:
            winreg.SetValueEx(key, NAME, 0, winreg.REG_SZ, f'"{FOLDER / "alcedo.exe"}"')
    start(FOLDER / "alcedo.exe")
    tell_leftover(OLD_NAME)
    print(f"{FOLDER} に導入した")


def uninstall():
    """取り外し"""
    refuse_others()
    with stopped():
        elevate("clear")
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, RUN) as key:
        for name in (NAME, OLD_NAME):
            forget_startup(key, name)
    if DATA.exists():
        shutil.rmtree(DATA)
    tell_leftover(NAME, OLD_NAME)
    print("取り外した")


def main():
    """引数に応じた処理"""
    match sys.argv[1:]:
        case ["install", source]:
            install(Path(source).resolve())
        case ["uninstall"]:
            uninstall()
        case [("place" | "clear") as action, report, *values] if ctypes.windll.shell32.IsUserAnAdmin():
            try:
                {"place": place, "clear": clear}[action](*values)
            except Exception:
                Path(report).write_text(traceback.format_exc(), encoding="utf-8")
                sys.exit(1)
        case _:
            sys.exit("使い方：install.py install <プログラムのあるフォルダー> | uninstall")


if __name__ == "__main__":
    main()
