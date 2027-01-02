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
# 例外として、昇格のコマンドは、昇格の指定を外して実物の PowerShell で確かめる。
# 起動のコマンドは、画面を出さない偽の本体を、実物のエクスプローラーから起動して確かめる。
# Windows のエラーの文の読み取りは、ないタスクを実物の schtasks に問い合わせて確かめる（読み取りのみ）。
# タスクの持ち主の判定は、Windows が標準で持つタスクを実物のタスク スケジューラに問い合わせて確かめる（読み取りのみ）。
#
# 引数: なし
# ==================================================

import contextlib
import io
import os
import subprocess
import sys
import tempfile
import time
import venv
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
others = set()
calls = []
broken = []
start = subprocess.Popen
sleep = time.sleep
run = subprocess.run
elevate = target.elevate
launch = target.start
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
    python = sys.executable

    def failure(code):
        """偽プログラムが `code` で終わるときの、失敗の文（成功なら `None`）"""
        program.write_text(f'@chcp 65001 >nul\n@>"%~3" echo %~4\n@exit {code}\n', encoding="ascii")
        try:
            elevate("place", str(program.parent))
        except SystemExit as stop:
            return str(stop)
        return None

    subprocess.run, sys.executable = run_unelevated, str(program)
    try:
        failed, succeeded = failure(1), failure(0)
    finally:
        subprocess.run, sys.executable = fake_run, python
    if failed is None:
        sys.exit("NG INS-9：昇格した側の失敗が伝わらない")
    if str(program.parent) not in failed:
        sys.exit(f"NG INS-1、INS-9：引用符を含むパスの受け渡しと失敗の表示：{failed}")
    if succeeded is not None:
        sys.exit(f"NG INS-1：昇格した側が成功しても失敗になる：{succeeded}")
    print("OK INS-1、INS-9：引用符を含むパスでの実行と、成功と失敗の判別")


def fake_start(program):
    """本体の起動の偽物"""
    calls.append((Path(program).name, "起動"))


def check_launch():
    """本体をエクスプローラーが起動し、導入スクリプトの権限と環境変数を引き継がないことの検査"""
    report = root / "launched.txt"
    folder = root / "O'Brien’s" / "body"
    venv.create(folder)
    (folder / "Lib" / "site-packages" / "sitecustomize.py").write_text(
        "import os\n"
        "from pathlib import Path\n"
        f"half, report = Path({str(report.with_suffix('.new'))!r}), Path({str(report)!r})\n"
        "half.write_text(os.environ.get('ALCEDO_TEST_MARK', 'なし'), encoding='utf-8')\n"
        "half.rename(report)\n"
        "os._exit(0)\n",
        encoding="utf-8",
    )

    os.environ["ALCEDO_TEST_MARK"] = "導入スクリプト"
    subprocess.run = run
    try:
        launch(folder / "Scripts" / "pythonw.exe")
    finally:
        subprocess.run = fake_run
        del os.environ["ALCEDO_TEST_MARK"]
    for _ in range(200):
        if report.exists():
            break
        sleep(0.05)
    else:
        sys.exit("NG INS-11：本体が起動しない")
    if (mark := report.read_text(encoding="utf-8")) != "なし":
        sys.exit(f"NG INS-11：導入スクリプトが本体を直接起動した：{mark}")
    print("OK INS-11：エクスプローラーからの本体の起動")


def check_owners():
    """実物のタスクの持ち主の判定の検査"""
    windows = r"Microsoft\Windows"
    readable, hidden = rf"{windows}\WindowsUpdate\Scheduled Start", rf"{windows}\UpdateOrchestrator\Schedule Work"
    found = target.others_tasks(readable, hidden, f"alcedo-none-{os.getpid()}")
    if found != [readable, hidden]:
        sys.exit(f"NG INS-12：別の利用者のタスクの判定：{found}")
    print("OK INS-12：読めるタスク、読めないタスク、ないタスクの持ち主の判定")


def check_others(title, act):
    """別の利用者のものがあるとき、何も変えずに断ることの検査"""
    calls.clear()
    reason = None
    try:
        act()
    except SystemExit as stop:
        reason = str(stop)
    if reason is None or "別の利用者" not in reason or calls:
        sys.exit(f"NG {title}：断り方：{reason}、{calls}")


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


def refuse(_action, *_values):
    """UAC の承認を断る、昇格の偽物"""
    sys.exit("承認されなかった")


def check_refused(title, act, *expected):
    """承認を断ったときの、失敗の表示と、終了させた本体の起動し直しの検査"""
    allowed, target.elevate = target.elevate, refuse
    calls.clear()
    try:
        act()
        sys.exit(f"NG {title}：承認を断っても続けた")
    except SystemExit as stop:
        if str(stop) != "承認されなかった":
            raise
    finally:
        target.elevate = allowed
    started = [name for name, action in calls if action == "起動"]
    if started != list(expected) or (started and calls[-1][1] != "起動"):
        sys.exit(f"NG {title}：起動し直し：期待 {expected}、実際 {calls}")


def printed(act):
    """処理が表示した文"""
    with contextlib.redirect_stdout(io.StringIO()) as out:
        act()
    return out.getvalue()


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


def check_placed(title):
    """置いたプログラムの内容と、自動起動の値の検査"""
    placed = [(target.FOLDER / program, BUILT / program) for program in target.programs("alcedo")]
    if different := [to.name for to, source in placed if not to.is_file() or to.read_bytes() != source.read_bytes()]:
        sys.exit(f"NG {title}：置いたプログラムが違う：{different}")
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, target.RUN) as key:
        value = winreg.QueryValueEx(key, "alcedo")[0]
    if value != f'"{target.FOLDER / "alcedo.exe"}"':
        sys.exit(f"NG {title}：自動起動の値：{value}")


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
try:
    target.run(["schtasks", "/query", "/tn", f"alcedo-none-{os.getpid()}"])
    sys.exit("NG INS-9：ないタスクの問い合わせが成功した")
except RuntimeError as e:
    if "\ufffd" in str(e):
        sys.exit(f"NG INS-9：Windows の文が文字化けする：{e}")
    print("OK INS-9：Windows のエラーの文の読み取り")
check_owners()
target.others_tasks = lambda *names: [name for name in names if name in others]
subprocess.run = fake_run
target.start = fake_start
time.sleep = lambda seconds: sleep(seconds / 10)
PROGRAMS.mkdir()
put("alcedo", BUILT)
new = {"alcedo"}
winreg.CreateKey(winreg.HKEY_CURRENT_USER, target.RUN).Close()
try:
    check_elevation()
    check_launch()
    check_refused("INS-9：新しい導入の承認を断った", lambda: target.install(BUILT))
    check("INS-9：新しい導入の承認を断った", set(), set(), set(), False)
    calls.clear()
    target.install(BUILT)
    check("INS-1：新しい導入", new, new, new, False)
    check_placed("INS-1：新しい導入")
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

    for name in ("alcedo", "rapiq"):
        others.add(name)
        check_others(f"INS-12：別の利用者の {name} がある導入", lambda: target.install(BUILT))
        check_others(f"INS-12：別の利用者の {name} がある取り外し", target.uninstall)
        check(f"INS-12：別の利用者の {name}", {"rapiq"}, {"rapiq"}, {"rapiq"}, True)
        others.clear()

    target.install(BUILT)
    check("INS-4：旧名からの入れ替え", new, new, new, True)
    if calls[0] != ("rapiq.exe", "--quit") or calls[-1] != ("alcedo.exe", "起動"):
        sys.exit(f"NG INS-4：終了と起動の順：{calls}")
    if calls[1] != ("alcedo.exe", "--quit"):
        sys.exit(f"NG INS-4：ほかの場所から動いている alcedo を終了させない：{calls}")
    if BUILT.parent != root:
        sys.exit(f"NG INS-1：テスト用でないプログラムは書き換えない：{BUILT}")
    for program in target.programs("alcedo"):
        (BUILT / program).write_text(f"更新後の {program}", encoding="utf-8")
    target.install(BUILT)
    check("INS-1、INS-7：更新", new, new, new, True)
    check_placed("INS-1、INS-7：更新")
    if SETTINGS.read_text(encoding="utf-8") != "利用者の設定":
        sys.exit("NG INS-7：更新で設定が変わった")

    def fail_to_quit(command, **options):
        """置こうとしている本体の終了だけが失敗する偽物"""
        if command == [str(BUILT / "alcedo.exe"), "--quit"]:
            raise OSError("終了できない")
        return fake_run(command, **options)

    subprocess.run = fail_to_quit
    calls.clear()
    try:
        target.install(BUILT)
        sys.exit("NG INS-9：終了に失敗しても更新を続けた")
    except OSError:
        pass
    finally:
        subprocess.run = fake_run
    if calls[-1:] != [("alcedo.exe", "起動")]:
        sys.exit(f"NG INS-9：終了に失敗した更新の後に起動し直さない：{calls}")
    print("OK INS-9：終了に失敗した更新の後の起動し直し")
    check_refused("INS-9：更新の承認を断った", lambda: target.install(BUILT), "alcedo.exe")
    check("INS-9：更新の承認を断った", new, new, new, True)
    check_refused("INS-9：取り外しの承認を断った", target.uninstall, "alcedo.exe")
    check("INS-9：取り外しの承認を断った", new, new, new, True)
    target.uninstall()
    check("INS-2：設定も含めた取り外し", set(), set(), set(), False)

    put_rapiq(with_startup=False)
    target.install(BUILT)
    check("INS-4：自動起動なしの引き継ぎ", new, new, set(), True)
    target.uninstall()

    put_rapiq(with_startup=True)
    check_refused("INS-9：旧名からの入れ替えの承認を断った", lambda: target.install(BUILT), "rapiq.exe")
    target.uninstall()
    check("INS-2：旧名のままの取り外し", set(), set(), set(), False)

    put_rapiq(with_startup=True)
    memo = PROGRAMS / "rapiq" / "memo.txt"
    memo.write_text("利用者のメモ", encoding="utf-8")
    text = printed(lambda: target.install(BUILT))
    check("INS-10：旧名のフォルダーにほかのファイルがある入れ替え", {"alcedo", "rapiq"}, new, new, True)
    if [path.name for path in memo.parent.iterdir()] != ["memo.txt"] or "memo.txt" not in text:
        sys.exit(f"NG INS-10：残したものの表示：{text}")
    if "alcedo.exe" in text:
        sys.exit(f"NG INS-10：導入したものを、残したものとして表示した：{text}")
    other = PROGRAMS / "alcedo" / "other.txt"
    other.write_text("ほかのファイル", encoding="utf-8")
    plugins = PROGRAMS / "alcedo" / "plugins"
    plugins.mkdir()
    text = printed(target.uninstall)
    check("INS-10：ほかのファイルがある取り外し", {"alcedo", "rapiq"}, set(), set(), False)
    if "other.txt、plugins" not in text or "memo.txt" not in text or "空のまま" in text:
        sys.exit(f"NG INS-10：残したものの表示：{text}")
    memo.unlink()
    other.unlink()
    plugins.rmdir()
    target.uninstall()
    check("INS-10：残したものを消した後の取り外し", set(), set(), set(), False)

    target.install(BUILT)
    lingering = PROGRAMS / "alcedo" / "ALCEDO.EXE.tmp"
    lingering.touch()
    faster, time.sleep = time.sleep, lambda seconds: lingering.unlink(missing_ok=True)
    target.uninstall()
    time.sleep = faster
    check("INS-2：消したファイルが一瞬だけ残る取り外し", set(), set(), set(), False)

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
