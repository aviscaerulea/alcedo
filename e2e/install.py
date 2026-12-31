#!/usr/bin/env python3
# vim: set ft=python ff=unix fenc=utf-8 ts=4 sw=4 sts=4 et :
# /// script
# requires-python = ">=3.12"
# ///
#
# ==================================================
# 導入、更新、取り外しの確認
# scripts/install.py を、一時フォルダーと一時的なレジストリキーに向けて実行する。
# UAC の昇格、タスク スケジューラ、プログラムの起動と終了は偽物に替え、呼び出しだけを記録する。
# 昇格のコマンドだけは、昇格の指定を外して実物の PowerShell で確かめる。
#
# 引数: なし
# ==================================================

import os
import subprocess
import sys
import tempfile
import winreg
from pathlib import Path

root = Path(tempfile.mkdtemp(prefix="alcedo-install-"))
os.environ["ProgramFiles"] = str(root / "programs")
os.environ["LOCALAPPDATA"] = str(root / "local")
sys.path.insert(0, str(Path(__file__).parent.parent / "scripts"))
sys.dont_write_bytecode = True
import install as target  # noqa: E402

PROGRAMS = root / "programs"
SETTINGS = root / "local" / "rapiq" / "settings.toml"
HOLD = [sys.executable, "-c", "input(1)"]

tasks = set()
calls = []
broken = []
start = subprocess.Popen
run = subprocess.run
elevate = target.elevate
copy = target.shutil.copyfile


def fake_run(command, **_options):
    """コマンドの偽物。タスクの登録と削除だけを覚え、`broken` にある操作は 1 回だけ失敗させる"""
    calls.append((Path(command[0]).name, command[1]))
    if command[1] in broken:
        broken.remove(command[1])
        return subprocess.CompletedProcess(command, 1, "", "失敗")
    known = command[0] == "schtasks" and command[3] in tasks
    if command[1] == "/create":
        tasks.add(command[3])
    if command[1] == "/delete":
        tasks.discard(command[3])
    return subprocess.CompletedProcess(command, int(command[1] == "/query" and not known), "", "")


def run_unelevated(command, **options):
    """昇格の指定を外した、PowerShell の実行"""
    script = command[3].replace("-Verb RunAs ", "")
    if script == command[3]:
        sys.exit("NG INS-1：昇格の指定を外せないため、実行しない")
    return run([*command[:3], script], **options)


def check_elevation():
    """引用符を含むパスの、管理者としての実行への受け渡しの検査"""
    program = root / "O'Brien’s" / "ok.cmd"
    program.parent.mkdir()
    program.write_text("@exit 0\n", encoding="ascii")
    python = sys.executable
    subprocess.run, subprocess.Popen, sys.executable = run_unelevated, start, str(program)
    try:
        elevate("place", str(program.parent))
    except SystemExit as stop:
        sys.exit(f"NG INS-1：引用符を含むパスで実行できない：{stop}")
    finally:
        subprocess.run, subprocess.Popen, sys.executable = fake_run, fake_start, python
    print("OK INS-1：引用符を含むパスでの実行")


def fake_start(command, **_options):
    """プログラムの起動の偽物"""
    calls.append((Path(command[0]).name, "起動"))


def copy_halfway(source, to):
    """本体だけを途中まで書いて失敗する、コピーの偽物"""
    if Path(source).name != "alcedo.exe":
        return copy(source, to)
    Path(to).write_text("途中", encoding="utf-8")
    raise OSError("ディスクの空きがない")


def fail_to_copy():
    """本体のコピーが途中で失敗する導入"""
    target.shutil.copyfile = copy_halfway
    try:
        target.install(BUILT)
        sys.exit("NG INS-1：本体のコピーに失敗しても導入を続けた")
    except OSError:
        pass
    finally:
        target.shutil.copyfile = copy


def startup():
    """自動起動に登録した名前"""
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, target.RUN) as key:
        return {winreg.EnumValue(key, at)[0] for at in range(winreg.QueryInfoKey(key)[1])}


def put(name, folder):
    """プログラムの偽物の配置"""
    folder.mkdir(parents=True, exist_ok=True)
    for program in target.programs(name):
        (folder / program).write_text(name, encoding="utf-8")


def put_rapiq(with_startup):
    """旧名で導入した状態の用意"""
    put("rapiq", PROGRAMS / "rapiq")
    tasks.add("rapiq")
    SETTINGS.parent.mkdir(parents=True, exist_ok=True)
    SETTINGS.write_text("利用者の設定", encoding="utf-8")
    if with_startup:
        with winreg.CreateKey(winreg.HKEY_CURRENT_USER, target.RUN) as key:
            winreg.SetValueEx(key, "rapiq", 0, winreg.REG_SZ, "rapiq.exe")


def check(title, folders, names, startups, has_settings):
    """フォルダー、タスク、自動起動、設定の検査"""
    actual = ({path.name for path in PROGRAMS.iterdir()}, tasks, startup(), SETTINGS.exists())
    expected = (folders, names, startups, has_settings)
    if actual != expected:
        sys.exit(f"NG {title}：期待 {expected}、実際 {actual}")
    print(f"OK {title}")


target.RUN = rf"Software\alcedo-install-{os.getpid()}"
BUILT = root / "built"
target.elevate = lambda action, *values: {"place": target.place, "clear": target.clear}[action](*values)
subprocess.run = fake_run
subprocess.Popen = fake_start
PROGRAMS.mkdir()
put("alcedo", BUILT)
new = {"alcedo"}
winreg.CreateKey(winreg.HKEY_CURRENT_USER, target.RUN).Close()
try:
    check_elevation()
    target.install(BUILT)
    check("INS-1：新しい導入", new, new, new, False)
    if calls[0] != ("alcedo.exe", "--quit"):
        sys.exit(f"NG INS-1：ほかの場所から動いている alcedo を終了させない：{calls}")
    target.uninstall()
    check("INS-2：取り外し", set(), set(), set(), False)

    broken.append("/create")
    try:
        target.install(BUILT)
        sys.exit("NG INS-1：タスクの登録に失敗しても導入を続けた")
    except RuntimeError:
        pass
    target.install(BUILT)
    check("INS-1：失敗した導入のやり直し", new, new, new, False)
    target.uninstall()

    fail_to_copy()
    if broken_body := target.installed():
        sys.exit(f"NG INS-1：書きかけの本体が残った：{broken_body}")
    target.install(BUILT)
    check("INS-1：本体のコピーに失敗した導入のやり直し", new, new, new, False)
    fail_to_copy()
    if (PROGRAMS / "alcedo" / "alcedo.exe").read_text(encoding="utf-8") != "alcedo":
        sys.exit("NG INS-1：更新の失敗で、元の本体が壊れた")
    (PROGRAMS / "alcedo" / "alcedo.exe.new").write_text("途中", encoding="utf-8")
    target.uninstall()
    check("INS-2：書きかけの本体も含めた取り外し", set(), set(), set(), False)

    put_rapiq(with_startup=True)
    (BUILT / "alcedo-indexer.exe").rename(BUILT / "none")
    calls.clear()
    try:
        target.install(BUILT)
        sys.exit("NG INS-6：プログラムが欠けていても導入した")
    except SystemExit as stop:
        if "alcedo-indexer.exe" not in str(stop) or "alcedo-cli.exe" in str(stop) or calls:
            sys.exit(f"NG INS-6：欠けたものの表示：{stop}、{calls}")
    check("INS-6：プログラムが欠けている", {"rapiq"}, {"rapiq"}, {"rapiq"}, True)
    (BUILT / "none").rename(BUILT / "alcedo-indexer.exe")

    target.install(BUILT)
    check("INS-4：旧名からの入れ替え", new, new, new, True)
    if calls[0] != ("rapiq.exe", "--quit") or calls[-1] != ("alcedo.exe", "起動"):
        sys.exit(f"NG INS-4：終了と起動の順：{calls}")
    if calls[1] != ("alcedo.exe", "--quit"):
        sys.exit(f"NG INS-4：ほかの場所から動いている alcedo を終了させない：{calls}")
    target.install(BUILT)
    check("INS-1、INS-7：更新", new, new, new, True)
    if SETTINGS.read_text(encoding="utf-8") != "利用者の設定":
        sys.exit("NG INS-7：更新で設定が変わった")
    target.uninstall()
    check("INS-2：設定も含めた取り外し", set(), set(), set(), False)

    put_rapiq(with_startup=False)
    target.install(BUILT)
    check("INS-4：自動起動なしの引き継ぎ", new, new, set(), True)
    target.uninstall()

    put_rapiq(with_startup=True)
    target.uninstall()
    check("INS-2：旧名のままの取り外し", set(), set(), set(), False)

    put_rapiq(with_startup=True)
    held = start(HOLD, cwd=PROGRAMS / "rapiq", stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    held.stdout.read(1)
    try:
        target.install(BUILT)
        check("INS-4：旧名のフォルダーが使用中", {"alcedo", "rapiq"}, new, new, True)
        if any((PROGRAMS / "rapiq").iterdir()):
            sys.exit("NG INS-4：旧名のプログラムが残っている")
    finally:
        held.communicate(b"\n")
    target.install(BUILT)
    check("INS-4：残ったフォルダーの後始末", new, new, new, True)
finally:
    winreg.DeleteKey(winreg.HKEY_CURRENT_USER, target.RUN)
    target.shutil.rmtree(root, ignore_errors=True)
