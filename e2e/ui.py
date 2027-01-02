#!/usr/bin/env python3
# vim: set ft=python ff=unix fenc=utf-8 ts=4 sw=4 sts=4 et :
# /// script
# requires-python = ">=3.12"
# ///
#
# ==================================================
# alcedo の画面テスト
# リリースビルドの alcedo.exe を、見えないデスクトップで動かして確かめる。
# 利用者の画面、キー操作、クリップボード、設定には触れない。場面ごとに別のプロセスで並行して実行する。
# 検査の番号は spec.md の要件に対応する。
#
# 引数:
#   sys.argv[1:]: 実行する場面の名前（省略時はすべて）
#
# 環境変数:
#   ALCEDO_SHOTS: 画面の画像を置くフォルダー（省略時は撮らない）
# ==================================================

import contextlib
import ctypes as C
import ctypes.wintypes as W
import json
import os
import queue
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
import winreg
import zlib
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

EXE = Path(__file__).parent.parent / "target" / "release" / "alcedo.exe"
VERSION = tomllib.loads((EXE.parents[2] / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]

WM_CLOSE, WM_SETTEXT, WM_GETTEXT, WM_GETTEXTLENGTH = 0x10, 0x0C, 0x0D, 0x0E
WM_KEYDOWN, WM_CHAR, WM_SYSKEYDOWN, WM_COMMAND, WM_HOTKEY = 0x100, 0x102, 0x104, 0x111, 0x312
WM_SETFOCUS, WM_KILLFOCUS = 0x7, 0x8
WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP = 0x201, 0x202, 0x204, 0x205
WM_ACTIVATE, WM_MOUSEACTIVATE, MA_NOACTIVATE, WM_NCLBUTTONDOWN, VK_F2 = 0x6, 0x21, 3, 0xA1, 0x71
WM_COPYDATA, WM_CONTEXTMENU, NIN_SELECT, WM_MOUSEMOVE, WM_DPICHANGED = 0x4A, 0x7B, 0x400, 0x200, 0x2E0
LB_GETTEXT, LB_GETTEXTLEN, LB_GETCOUNT, LB_SETCURSEL, LB_GETCURSEL = 0x189, 0x18A, 0x18B, 0x186, 0x188
LB_GETITEMHEIGHT, LB_GETTOPINDEX, TTM_GETTEXT = 0x1A1, 0x18E, 0x438
CB_SETCURSEL, CBN_SELCHANGE = 0x14E, 1
EM_SETSEL = 0xB1
VK_RETURN, VK_CONTROL, VK_ESCAPE, VK_DOWN, VK_HOME, VK_F1 = 0x0D, 0x11, 0x1B, 0x28, 0x24, 0x70
NIM_ADD, NIM_MODIFY, NIM_DELETE = 0, 1, 2
ROOTS, STATUS, UPDATE, EXCLUSIONS, EXCLUSION_REMOVE, KIND, TEXT, EXCLUSION_ADD, COUNT = 10, 13, 14, 20, 21, 22, 23, 24, 26
OTHER_INTERVAL, HOTKEY, STARTUP, MESSAGE, SAVE, BM_CLICK = 31, 32, 33, 34, 1, 0xF5
UPDATE_PLACE, LOCAL_INTERVAL, COLOR, REFLECT, SEARCH_DELAY, SHOW_MARKS = 15, 30, 37, 45, 46, 47
BAR_FONT, BAR_FONT_CHANGE, LIST_FONT, LIST_FONT_CHANGE, FONT_RESET = range(48, 53)
RUN = r"Software\Microsoft\Windows\CurrentVersion\Run"
APPROVED = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"
BM_GETCHECK = 0xF0

user = C.WinDLL("user32", use_last_error=True)
gdi = C.WinDLL("gdi32")
kernel = C.WinDLL("kernel32", use_last_error=True)
user.SetProcessDpiAwarenessContext(C.c_void_p(-4))
for library, name, arguments, result in [
    (user, "CreateWindowStationW", [W.LPCWSTR, W.DWORD, W.DWORD, C.c_void_p], C.c_void_p),
    (user, "SetProcessWindowStation", [C.c_void_p], W.BOOL),
    (user, "GetUserObjectInformationW", [C.c_void_p, C.c_int, C.c_void_p, W.DWORD, C.c_void_p], W.BOOL),
    (user, "CreateDesktopW", [W.LPCWSTR, C.c_void_p, C.c_void_p, W.DWORD, W.DWORD, C.c_void_p], C.c_void_p),
    (user, "SetThreadDesktop", [C.c_void_p], W.BOOL),
    (user, "SendMessageW", [W.HWND, W.UINT, C.c_size_t, C.c_void_p], C.c_ssize_t),
    (user, "PostMessageW", [W.HWND, W.UINT, C.c_size_t, C.c_ssize_t], W.BOOL),
    (user, "FindWindowExW", [W.HWND, W.HWND, W.LPCWSTR, W.LPCWSTR], W.HWND),
    (user, "GetDlgItem", [W.HWND, C.c_int], W.HWND),
    (user, "DefWindowProcW", [W.HWND, W.UINT, C.c_size_t, C.c_ssize_t], C.c_ssize_t),
    (user, "CreateWindowExW", [W.DWORD, W.LPCWSTR, W.LPCWSTR, W.DWORD, *[C.c_int] * 4, W.HWND, W.HMENU, W.HINSTANCE,
                               C.c_void_p], W.HWND),
    (user, "GetClipboardData", [W.UINT], C.c_void_p),
    (user, "GetWindowDC", [W.HWND], W.HDC),
    (user, "ReleaseDC", [W.HWND, W.HDC], C.c_int),
    (user, "PrintWindow", [W.HWND, W.HDC, W.UINT], W.BOOL),
    (gdi, "CreateCompatibleDC", [W.HDC], W.HDC),
    (gdi, "CreateCompatibleBitmap", [W.HDC, C.c_int, C.c_int], W.HBITMAP),
    (gdi, "SelectObject", [W.HDC, W.HGDIOBJ], W.HGDIOBJ),
    (gdi, "DeleteObject", [W.HGDIOBJ], W.BOOL),
    (gdi, "DeleteDC", [W.HDC], W.BOOL),
    (gdi, "GetDIBits", [W.HDC, W.HBITMAP, W.UINT, W.UINT, C.c_void_p, C.c_void_p, W.UINT], C.c_int),
    (user, "GetParent", [W.HWND], W.HWND),
    (kernel, "VirtualAllocEx", [W.HANDLE, C.c_void_p, C.c_size_t, W.DWORD, W.DWORD], C.c_void_p),
    (kernel, "WriteProcessMemory", [W.HANDLE, C.c_void_p, C.c_void_p, C.c_size_t, C.c_void_p], W.BOOL),
    (kernel, "ReadProcessMemory", [W.HANDLE, C.c_void_p, C.c_void_p, C.c_size_t, C.c_void_p], W.BOOL),
    (kernel, "GlobalLock", [C.c_void_p], C.c_void_p),
    (kernel, "GlobalUnlock", [C.c_void_p], W.BOOL),
]:
    function = getattr(library, name)
    function.argtypes, function.restype = arguments, result

WindowProc = C.WINFUNCTYPE(C.c_ssize_t, W.HWND, W.UINT, C.c_size_t, C.c_ssize_t)


class StartupInfo(C.Structure):
    """STARTUPINFOW"""

    _fields_ = [
        ("cb", W.DWORD), ("reserved", W.LPWSTR), ("desktop", W.LPWSTR), ("title", W.LPWSTR),
        ("numbers", W.DWORD * 8), ("show", W.WORD), ("cb2", W.WORD), ("reserved2", C.c_void_p),
        ("handles", W.HANDLE * 3),
    ]


class ProcessInfo(C.Structure):
    """PROCESS_INFORMATION"""

    _fields_ = [("process", W.HANDLE), ("thread", W.HANDLE), ("pid", W.DWORD), ("tid", W.DWORD)]


class WindowClass(C.Structure):
    """WNDCLASSW"""

    _fields_ = [
        ("style", W.UINT), ("proc", WindowProc), ("extra", C.c_int * 2), ("instance", W.HINSTANCE),
        ("icon", W.HANDLE), ("cursor", W.HANDLE), ("brush", W.HANDLE), ("menu", W.LPCWSTR), ("name", W.LPCWSTR),
    ]


class CopyData(C.Structure):
    """COPYDATASTRUCT"""

    _fields_ = [("kind", C.c_size_t), ("size", W.DWORD), ("data", C.c_void_p)]


def until(condition, limit=8):
    """条件が成り立つまでの待機"""
    end = time.perf_counter() + limit
    while time.perf_counter() < end:
        if condition():
            return True
        time.sleep(0.01)
    return bool(condition())


def repeat(act, condition, times=5):
    """条件が成り立つまでの、操作の繰り返し

    見えないデスクトップでは、メニューの準備やキーの状態の反映の前に操作が届くことがある。
    """
    for _ in range(times):
        act()
        if until(condition, 1):
            return True
    return False


def read_text(window):
    """ウィンドウの文字列"""
    length = user.SendMessageW(window, WM_GETTEXTLENGTH, 0, None)
    text = C.create_unicode_buffer(length + 1)
    user.SendMessageW(window, WM_GETTEXT, length + 1, text)
    return text.value


def list_items(window):
    """一覧のすべての行

    長さを聞いてから受け取るまでに長い行へ変わりうるため、バッファには余裕を持たせる。
    """
    items = []
    for at in range(user.SendMessageW(window, LB_GETCOUNT, 0, None)):
        text = C.create_unicode_buffer(user.SendMessageW(window, LB_GETTEXTLEN, at, None) + 4096)
        user.SendMessageW(window, LB_GETTEXT, at, text)
        items.append(text.value)
    return items


class Tray:
    """見えないデスクトップに置く、偽の通知領域

    Windows はアイコンの指示を、同じデスクトップの Shell_TrayWnd へ WM_COPYDATA で送る。
    """

    def __init__(self):
        self.calls, self.window, self.message, self.notice, self.refuses = [], None, 0, "", False
        ready = threading.Event()
        threading.Thread(target=self._run, args=(ready,), daemon=True).start()
        assert ready.wait(5)

    def _run(self, ready):
        """通知領域のウィンドウに届くメッセージの処理"""
        assert user.SetThreadDesktop(DESKTOP_HANDLE), C.get_last_error()
        self.proc = WindowProc(self._receive)
        user.RegisterClassW(C.byref(WindowClass(proc=self.proc, name="Shell_TrayWnd")))
        assert user.CreateWindowExW(0, "Shell_TrayWnd", None, 0x80000000, 0, 0, 1, 1, None, None, None, None)
        ready.set()
        message = W.MSG()
        while user.GetMessageW(C.byref(message), None, 0, 0) > 0:
            user.DispatchMessageW(C.byref(message))

    def _receive(self, window, message, wparam, lparam):
        """指示の記録"""
        if message != WM_COPYDATA:
            return user.DefWindowProcW(window, message, wparam, lparam)
        copy = C.cast(lparam, C.POINTER(CopyData))[0]
        raw = C.string_at(copy.data, copy.size)
        call, _, owner, _, flags, notify = struct.unpack_from("<6I", raw, 4)
        if self.refuses:
            return 0
        if call == NIM_ADD:
            self.window, self.message = owner, notify
        if call == NIM_MODIFY and flags & 0x10:
            self.notice = raw.decode("utf-16-le", "replace")
        self.calls.append(call)
        return 1

    def act(self, event):
        """アイコンの操作の通知"""
        user.PostMessageW(self.window, self.message, 60 << 16 | 60, 1 << 16 | event)


class App:
    """見えないデスクトップで動かす alcedo"""

    def __init__(self, option=""):
        self.tray = TRAY
        startup = StartupInfo(cb=C.sizeof(StartupInfo), desktop=DESKTOP)
        info = ProcessInfo()
        line = C.create_unicode_buffer(f'"{EXE}" {option}')
        made = kernel.CreateProcessW(None, line, None, None, False, 0, None, None, C.byref(startup), C.byref(info))
        assert made, C.get_last_error()
        self.process, self.pid = W.HANDLE(info.process), info.pid

    def ready(self, count=1):
        """最初の索引ができるまでの待機"""
        assert until(lambda: user.FindWindowExW(None, None, "alcedo-bar", NAME)), "検索バーのウィンドウがない"
        self.bar = user.FindWindowExW(None, None, "alcedo-bar", NAME)
        assert until(lambda: user.GetDlgItem(self.bar, 101)), "検索バーの部品がない"
        self.edit, self.list = user.GetDlgItem(self.bar, 100), user.GetDlgItem(self.bar, 101)
        assert until(lambda: any(DATA.glob("index-*.bin"))) or not count, "索引を保存していない"
        return self

    def visible(self):
        """検索バーを表示しているか"""
        return bool(user.GetWindowLongW(W.HWND(self.bar), -16) & 0x10000000)

    def show(self):
        """ショートカットキーでの表示"""
        user.PostMessageW(self.bar, WM_HOTKEY, 1, 0)
        assert until(self.visible), "検索バーが現れない"

    def reopen(self):
        """閉じていれば表示"""
        if not self.visible():
            self.show()

    def type(self, text):
        """入力欄の文字の差し替え"""
        user.PostMessageW(self.edit, EM_SETSEL, 0, -1)
        for letter in text:
            user.PostMessageW(self.edit, WM_CHAR, ord(letter), 0)

    def items(self):
        """結果のうち、この PC のアプリを除いた行"""
        return [item for item in list_items(self.list) if item.startswith(TOP)]

    def finds(self, text, expected):
        """入力した文字に対して、期待どおりの結果が並ぶまでの待機"""
        self.type(text)
        paths = [f"{TOP}\\{name}" for name in expected]
        assert until(lambda: self.items() == paths), f"{text}: {self.items()} != {paths}"

    def key(self, key, message=WM_KEYDOWN):
        """入力欄でのキー入力"""
        user.PostMessageW(self.edit, message, key, 0)

    def control(self, key, char=None, held=False):
        """Ctrl を押しながらのキー入力。`held` のとき、押し続けて繰り返した分も送る"""
        ours, theirs = kernel.GetCurrentThreadId(), user.GetWindowThreadProcessId(W.HWND(self.bar), None)
        assert user.AttachThreadInput(ours, theirs, True), C.get_last_error()
        state = (C.c_ubyte * 256)()
        state[VK_CONTROL] = 0x80
        user.SetKeyboardState(state)
        for lparam in [0, 1 << 30][:1 + held]:
            user.SendMessageW(self.edit, WM_KEYDOWN, key, lparam)
            if char:
                user.SendMessageW(self.edit, WM_CHAR, char, lparam)
        user.SetKeyboardState((C.c_ubyte * 256)())
        user.AttachThreadInput(ours, theirs, False)

    def choose(self, key):
        """開いたメニューでの選択"""
        menu = lambda: user.FindWindowExW(None, None, "#32768", None)
        closed = lambda: not user.IsWindowVisible(W.HWND(menu()))
        assert until(lambda: not closed()), "メニューが現れない"
        shoot(menu(), "menu")
        assert repeat(lambda: user.PostMessageW(self.bar, WM_CHAR, ord(key), 0), closed), "メニューが閉じない"

    def version(self):
        """通知領域のメニューで、最上段に出る文字列"""
        self.tray.act(WM_CONTEXTMENU)
        popup = lambda: user.FindWindowExW(None, None, "#32768", None)
        assert until(lambda: user.IsWindowVisible(W.HWND(popup()))), "メニューが現れない"
        top = C.create_unicode_buffer(100)
        user.GetMenuStringW(W.HMENU(user.SendMessageW(popup(), 0x1E1, 0, None)), 0, top, 100, 0x400)
        return top.value

    def settings(self):
        """通知領域からの、設定画面の表示"""
        self.tray.act(NIN_SELECT)
        return self.form()

    def form(self):
        """設定画面が現れるまでの待機"""
        assert until(lambda: user.FindWindowExW(None, None, "alcedo-settings", None)), "設定画面が現れない"
        form = Form(user.FindWindowExW(None, None, "alcedo-settings", None))
        assert until(lambda: form.text(HOTKEY)), "設定画面の中身が出ない"
        return form

    def tip(self, part):
        """部品のツールチップの文字列

        受け渡しに使うメモリは、alcedo のプロセスの中に置く。
        """
        window = user.FindWindowExW(None, None, "tooltips_class32", None)
        place = kernel.VirtualAllocEx(self.process, None, 4096, 0x3000, 4)
        owner = user.GetParent(W.HWND(part))
        tool = struct.pack("<IIQQ16xQQQQ", 72, 0, owner, part, 0, place + 128, 0, 0)
        assert kernel.WriteProcessMemory(self.process, place, tool, len(tool), None), C.get_last_error()
        user.SendMessageW(window, TTM_GETTEXT, 1000, place)
        text = C.create_unicode_buffer(1000)
        assert kernel.ReadProcessMemory(self.process, place + 128, text, 2000, None), C.get_last_error()
        return text.value

    def scale(self):
        """画面の拡大率"""
        area = area_of(self.bar)
        return (area.right - area.left) / 760

    def marks(self):
        """ダークの配色での、除外の下線がある横の位置と、その下に文字があるか"""
        width, _, raw = capture(self.bar)
        top = area_of(self.edit).bottom - area_of(self.bar).top
        line = raw[top * width * 4:(top + 1) * width * 4]
        below = raw[(top + int(2 * self.scale())) * width * 4:(int(58 * self.scale()) - 1) * width * 4]
        pixels = lambda part: [part[at:at + 3] for at in range(0, len(part), 4)]
        return [x for x, pixel in enumerate(pixels(line)) if pixel == b"\x87\x8f\xff"], set(pixels(below)) != {b"\x26\x24\x24"}

    def help(self):
        """ヘルプを表示しているか"""
        window = user.FindWindowExW(None, None, "alcedo-help", None)
        assert window, f"ヘルプのウィンドウがない。alcedo が終了したか：{self.exited(1)}"
        return bool(user.GetWindowLongW(W.HWND(window), -16) & 0x10000000)

    def exited(self, limit=8):
        """プロセスの終了の待機"""
        return kernel.WaitForSingleObject(self.process, int(limit * 1000)) == 0


class Form:
    """設定画面"""

    def __init__(self, window):
        self.window = window

    def part(self, number):
        """部品"""
        return user.GetDlgItem(self.window, number)

    def text(self, number):
        """部品の文字列"""
        return read_text(self.part(number))

    def write(self, number, text):
        """部品への入力"""
        user.SendMessageW(self.part(number), WM_SETTEXT, 0, C.create_unicode_buffer(text))

    def click(self, number):
        """ボタンのクリック"""
        user.SendMessageW(self.part(number), BM_CLICK, 0, None)

    def select(self, number, at):
        """選択欄か一覧での選択"""
        message = LB_SETCURSEL if number in (ROOTS, EXCLUSIONS) else CB_SETCURSEL
        user.SendMessageW(self.part(number), message, at, None)
        user.SendMessageW(self.window, WM_COMMAND, CBN_SELCHANGE << 16 | number, None)

    def choose_kind(self, at):
        """除外の種類の選択"""
        self.select(KIND, at)

    def close(self):
        """設定画面を閉じる操作"""
        user.PostMessageW(self.window, WM_CLOSE, 0, 0)
        assert until(lambda: not user.IsWindow(W.HWND(self.window)))


def capture(window):
    """ウィンドウの幅、高さと、左上からの画素（1 画素は青、緑、赤、余りの 4 バイト）"""
    area = W.RECT()
    user.GetWindowRect(W.HWND(window), C.byref(area))
    width, height = area.right - area.left, area.bottom - area.top
    source = user.GetWindowDC(window)
    target = gdi.CreateCompatibleDC(source)
    bitmap = gdi.CreateCompatibleBitmap(source, width, height)
    before = gdi.SelectObject(target, bitmap)
    user.PrintWindow(window, target, 2)
    header = C.create_string_buffer(struct.pack("<IiiHHIIiiII", 40, width, -height, 1, 32, *[0] * 6) + bytes(16))
    pixels = C.create_string_buffer(width * height * 4)
    gdi.GetDIBits(target, bitmap, 0, height, pixels, header, 0)
    gdi.SelectObject(target, before)
    gdi.DeleteObject(bitmap)
    gdi.DeleteDC(target)
    user.ReleaseDC(window, source)
    return width, height, pixels.raw


def shoot(window, name):
    """画面の画像の保存"""
    if not (folder := os.environ.get("ALCEDO_SHOTS")):
        return
    width, height, raw = capture(window)
    rows = bytearray()
    for y in range(height):
        row = raw[y * width * 4:(y + 1) * width * 4]
        rows += b"\0" + bytes(value for x in range(0, len(row), 4) for value in (row[x + 2], row[x + 1], row[x]))
    chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    size = chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
    image = b"\x89PNG\r\n\x1a\n" + size + chunk(b"IDAT", zlib.compress(bytes(rows))) + chunk(b"IEND", b"")
    Path(folder, f"{SCENE}-{name}.png").write_bytes(image)


def area_of(window):
    """ウィンドウの範囲（画面の座標）"""
    area = W.RECT()
    user.GetWindowRect(W.HWND(window), C.byref(area))
    return area


def change_dpi(window, dpi, place):
    """画面の拡大率の変更の通知。`place` は Windows が勧める位置とする"""
    user.SendMessageW(window, WM_DPICHANGED, dpi << 16 | dpi, C.byref(W.RECT(*place)))


def put(*names, text=""):
    """テスト用のファイルの作成"""
    for name in names:
        path = FILES / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")


def configure(roots=None, top="", **rules):
    """設定ファイルの作成。`top` は、表に入れない項目の行とする"""
    lines = [f"other_interval = 60\n{top}\n[rules]\nroots = {json.dumps(roots or [TOP])}"]
    lines += [f"{name} = {json.dumps(value)}" for name, value in rules.items()]
    lines.append(f"[hotkey]\nmodifiers = 7\nkey = {KEY}\n")
    (DATA / "settings.toml").write_text("\n".join(lines), encoding="utf-8")


def saved():
    """保存された設定"""
    return tomllib.loads((DATA / "settings.toml").read_text(encoding="utf-8"))


def scene_bar():
    """BAR-1、BAR-3、BAR-7、BAR-14、FND-1〜FND-4、EXC-1：表示、照合、並び順、スクロール、閉じる操作"""
    put("設計/ＡＢＣ見積.txt", "設計/memo.txt", "サーバー/log.txt", "server-log.txt", "log.txt", "skip/log.txt", "a.bak")
    put(*[f"多数{at:02}.txt" for at in range(60)])
    for name, age in [("log.txt", 0), ("server-log.txt", 9), ("サーバー/log.txt", 5), ("設計/memo.txt", 1), ("設計/ＡＢＣ見積.txt", 2)]:
        os.utime(FILES / name, (2e9 - age, 2e9 - age))
    configure(folder_names=["skip"], extensions=["bak"])
    app = App().ready()
    assert not app.visible(), "BAR-1: 起動しただけで表示した"
    app.show()
    area, work = area_of(app.bar), W.RECT()
    user.SystemParametersInfoW(0x30, 0, C.byref(work), 0)
    middle = (area.left + area.right) / 2, (area.top + area.bottom) / 2
    assert abs(middle[0] - (work.left + work.right) / 2) < 3, "BAR-1: 左右の中央にない"
    assert (work.bottom - work.top) * 0.2 < middle[1] < (work.bottom - work.top) / 2, "BAR-1: 中央より上にない"
    shoot(app.bar, "empty")
    for missing in ["abc みつもり", "ｓｋｉｐ", "bak"]:
        app.finds("設計 abc", ["設計\\ＡＢＣ見積.txt"])
        app.finds(missing, [])
    app.finds("ABC 設計", ["設計\\ＡＢＣ見積.txt"])
    app.finds("さーばー LOG", ["サーバー\\log.txt"])
    app.finds("log", ["log.txt", "サーバー\\log.txt", "server-log.txt"])
    app.finds("設計", ["設計", "設計\\memo.txt", "設計\\ＡＢＣ見積.txt"])
    shoot(app.bar, "results")
    app.type("多数")
    assert until(lambda: len(app.items()) == 60), f"BAR-14: 結果が足りない：{len(app.items())}"
    for name, message, down, up in [("ホイール", 0x20A, -120 << 16 & 0xFFFFFFFF, 120 << 16), ("スクロールバー", 0x115, 3, 2)]:
        times = []
        for step in [down] * 4 + [up] * 4:
            before, begin = user.SendMessageW(app.list, LB_GETTOPINDEX, 0, 0), time.perf_counter()
            user.SendMessageW(app.list, message, step, 0)
            user.UpdateWindow(app.list)
            times.append(time.perf_counter() - begin)
            moved = user.SendMessageW(app.list, LB_GETTOPINDEX, 0, 0) - before
            assert (moved > 0) == (step == down) and moved, f"BAR-14: {name}で動かない：{moved}"
        assert sorted(times)[4] < 0.05, f"BAR-14: {name}のスクロールが遅い：{times}"
    shoot(app.bar, "scrolled")
    app.key(VK_ESCAPE)
    assert until(lambda: not app.visible()), "BAR-3: Esc で閉じない"
    app.show()
    assert read_text(app.edit) == "" and app.items() == [], "BAR-1: 前の入力が残っている"
    user.PostMessageW(app.bar, WM_HOTKEY, 1, 0)
    assert until(lambda: not app.visible()), "BAR-3: ショートカットキーで閉じない"
    app.show()
    user.PostMessageW(app.bar, 6, 0, 0)
    assert until(lambda: not app.visible()), "BAR-3: ほかのウィンドウへ移っても閉じない"
    app.show()
    user.PostMessageW(app.bar, WM_CLOSE, 0, 0)
    assert until(lambda: not app.visible()), "BAR-3: Alt+F4 で閉じない"
    App()
    assert until(app.visible), "BAR-7: 2 つ目の起動で検索バーが開かない"
    user.SendMessageW(app.bar, WM_ACTIVATE, 1, None)
    assert App().exited(), "BAR-7: 表示中に起動し直したプロセスが終了しない"
    assert not until(lambda: not app.visible(), 1), "BAR-7: 表示中に起動し直すと検索バーが閉じる"
    before = area_of(app.bar)
    user.SetWindowPos(W.HWND(app.bar), None, before.left + 50, before.top + 50, 300, before.bottom - before.top, 0x14)
    assert area_of(app.bar).left == before.left + 50
    user.SendMessageW(app.bar, 0x7E, 0, None)
    place = lambda: ((now := area_of(app.bar)).left, now.top, now.right)
    assert until(lambda: place() == (before.left, before.top, before.right)), f"BAR-1: 画面の構成の変更で合わせ直さない：{place()}"


def scene_delay():
    """BAR-15〜BAR-17、SET-2、SET-16：入力してから検索を始めるまでの時間"""
    script = 'CreateObject("Scripting.FileSystemObject").CreateTextFile(WScript.ScriptFullName & ".opened").Close'
    put("alcedomark-a.vbs", "alcedomark-b.vbs", text=script)
    configure(top="search_delay = 1000")
    app = App().ready()
    app.show()
    app.type("alcedomark")
    time.sleep(0.6)
    begin = time.perf_counter()
    app.type("alcedomark-a")
    assert until(app.items), "BAR-15: 待った後に検索しない"
    waited = time.perf_counter() - begin
    assert 0.95 < waited < 1.6, f"BAR-15: 最後の入力から数えていない：{waited}"
    assert app.items() == [f"{TOP}\\alcedomark-a.vbs"]
    app.type("\b")
    assert until(lambda: app.items() == [], 0.6), "BAR-17: 入力を消しても、すぐに結果が消えない"
    app.type("alcedomark-b")
    app.type("\b")
    assert not until(app.items, 1.3), "BAR-17: 入力を消した後に検索した"
    app.type("alcedomark-b")
    app.key(VK_ESCAPE)
    assert until(lambda: not app.visible())
    app.show()
    assert not until(app.items, 1.3), "BAR-17: 閉じた後に検索した"
    app.type("alcedomark-b")
    app.key(VK_RETURN)
    assert until(lambda: not app.visible(), 0.7), "BAR-16: Enter を押しても待っている"
    assert until((FILES / "alcedomark-b.vbs.opened").exists), "BAR-16: 先頭の結果を開かない"
    form = app.settings()
    assert form.text(SEARCH_DELAY) == "1000"
    form.write(SEARCH_DELAY, "1001")
    form.click(SAVE)
    assert "0〜1000" in form.text(MESSAGE) and saved()["search_delay"] == 1000, "SET-16: 範囲外の時間を保存した"
    form.write(SEARCH_DELAY, "0")
    form.click(SAVE)
    assert saved()["search_delay"] == 0, "SET-2: 時間を保存しない"
    app.reopen()
    app.type("alcedomark-a")
    assert until(app.items, 0.6), "SET-2: 保存した時間を使わない"


def scene_query():
    """FND-6〜FND-12、BAR-18〜BAR-20、CLI-1、CLI-5：除外、まとまり、除外の下線"""
    put("ほげ.txt", "ほげ ふが.txt", "ふが ほげ.txt", "ほげ-ふが.txt", "-ほげ.txt", "ーほげ.txt")
    put("録画/ほげ.txt", "録画メモ ほげ.txt", "docs/old/ほげ.txt", "docs/new/ほげ.txt")
    configure(top='close_on_blur = false\ncolor = "dark"')
    app = App().ready()
    app.show()
    plain = ["ほげ.txt", "-ほげ.txt", "ーほげ.txt"]
    for text, expected in [
        ("ほげ ふが", ["ほげ ふが.txt", "ふが ほげ.txt", "ほげ-ふが.txt"]),
        ('"ほげ ふが"', ["ほげ ふが.txt"]),
        ('"ほげ ふが', ["ほげ ふが.txt"]),
        ("ほげ -ふが -docs -録画", plain),
        (f"ほげ{' ' * 600}-ふが -docs -録画", plain),
        ('ほげ -"ほげ ふが" -docs -録画', [*plain, "ふが ほげ.txt", "ほげ-ふが.txt"]),
        ('"-ほげ"', ["-ほげ.txt"]),
        ("ほげ-ふが", ["ほげ-ふが.txt"]),
        ('"ほげ" -docs\\old docs', ["docs\\new\\ほげ.txt"]),
        ("-ほげ", []),
        ("ほげ -ほげ", []),
        ("ほげ ?写真 -docs -録画 -ふが", plain),
    ]:
        app.finds('"ーほげ"', ["ーほげ.txt"])
        app.type(text)
        paths = sorted(f"{TOP}\\{name}" for name in expected)
        assert until(lambda: sorted(app.items()) == paths), f"FND-6〜FND-12: {text}: {app.items()} != {paths}"

    run = lambda *words: subprocess.run([EXE.with_name("alcedo-cli.exe"), *words], capture_output=True, text=True, encoding="utf-8")
    for words in [['"ほげ ふが"'], ["ほげ", "-ふが"]]:
        app.finds('"ーほげ"', ["ーほげ.txt"])
        app.type(" ".join(words))
        found = run(*words).stdout.splitlines()
        assert found and until(lambda: app.items() == found), f"CLI-1: 検索バーと違う：{words}: {found} != {app.items()}"
    refused = run("ほげ", "?写真")
    assert refused.returncode == 2 and not refused.stdout and "?写真" in refused.stderr, f"CLI-5: {refused}"

    app.type("ほげ -ふが")
    assert until(lambda: app.marks()[0]), "BAR-18: 除外に下線が出ない"
    places, has_label = app.marks()
    assert len(places) < places[-1] - places[0] + 1, "BAR-18: 破線になっていない"
    assert has_label, "BAR-19: 「除く」が出ない"
    shoot(app.bar, "marks")
    for text in ["ほげ ふが", 'ほげ "-ふが"', "ほげ -", "2026-11-22"]:
        app.type("ほげ -ふが")
        assert until(lambda: app.marks()[0])
        app.type(text)
        assert until(lambda: app.marks() == ([], False)), f"BAR-18: 除外でないのに下線が出る：{text}"
    app.type("ほげ" * 30 + " -ふが")
    left, right = (getattr(area_of(app.edit), side) - area_of(app.bar).left for side in ("left", "right"))
    near_end = lambda: (at := app.marks()[0]) and right - 30 * app.scale() < at[-1] < right and at[0] >= left
    assert until(near_end), f"BAR-18: 横に流れた文字に合わない：{app.marks()[0]}、{left}〜{right}"
    shoot(app.bar, "marks-long")
    app.key(VK_HOME)
    assert until(lambda: app.marks() == ([], False)), "BAR-18: 先頭へ戻しても下線が残る"
    app.type("ほげ -ふが")
    assert until(lambda: app.marks()[1])
    form = app.settings()
    form.click(SHOW_MARKS)
    form.click(SAVE)
    assert saved()["show_marks"] is False, "BAR-20: 設定を保存しない"
    assert until(lambda: app.marks()[0] and not app.marks()[1]), "BAR-20: 文字が消えないか、下線まで消えた"
    form.close()
    app.key(VK_ESCAPE)
    assert until(lambda: not app.visible())
    app.show()
    assert until(lambda: app.marks() == ([], False)), "BAR-18: 閉じる前の下線が残っている"


def scene_help():
    """HLP-1〜HLP-3：検索条件の書き方のヘルプ、ACT-4：使えない名前の理由の表示、EXC-3、EXC-4：名前の入力中の除外の案内"""
    put("ほげ.txt")
    configure(top='close_on_blur = false\ncolor = "dark"')
    app = App().ready()
    app.show()
    scale = app.scale()
    icon = round(29 * scale) << 16 | round((760 - 28) * scale)
    press = lambda window, place, message=WM_LBUTTONDOWN: user.PostMessageW(window, message, 0, place)
    opened, closed = (lambda: app.help()), (lambda: not app.help())
    window = user.FindWindowExW(None, None, "alcedo-help", None)
    assert closed(), "HLP-1: 検索バーと一緒にヘルプが開いた"

    press(app.bar, icon)
    assert until(opened), "HLP-2: アイコンのクリックで開かない"
    bar, place, work = area_of(app.bar), area_of(window), W.RECT()
    user.SystemParametersInfoW(0x30, 0, C.byref(work), 0)
    assert place.top >= bar.top + int(58 * scale) and place.right < bar.right, "HLP-2: 検索バーに重なる"
    assert place.bottom <= work.bottom and place.bottom > bar.bottom, "HLP-2: 画面に収まらない"
    shoot(window, "dark")
    press(app.bar, icon)
    assert until(closed), "HLP-3: アイコンのクリックで閉じない"

    def check(name, act):
        app.key(VK_F1)
        assert until(opened), f"HLP-2: F1 で開かない（{name}の前）"
        act()
        assert until(closed), f"HLP-3: {name}で閉じない"
        assert app.visible(), f"HLP-3: {name}で検索バーまで閉じた"

    check("F1", lambda: app.key(VK_F1))
    check("Esc", lambda: app.key(VK_ESCAPE))
    check("文字の入力", lambda: app.type("ほげ"))
    assert until(app.items)
    check("入力欄のクリック", lambda: press(app.edit, 5 << 16 | 5))
    check("一覧のクリック", lambda: press(app.list, 5 << 16 | 20, WM_RBUTTONDOWN))
    check("一覧のスクロールバーのクリック", lambda: press(app.list, 0, WM_NCLBUTTONDOWN))
    check("検索バーの余白のクリック", lambda: press(app.bar, 5 << 16 | 5))
    check("ほかのウィンドウへの切り替え", lambda: user.PostMessageW(app.bar, WM_ACTIVATE, 0, 0))

    user.PostMessageW(app.bar, WM_ACTIVATE, 1, 0)
    renaming = lambda: user.GetWindowLongW(W.HWND(user.GetDlgItem(app.bar, 102)), -16) & 0x10000000
    name = user.GetDlgItem(app.bar, 102)
    height = lambda: area_of(app.bar).bottom - area_of(app.bar).top
    plain = height()
    app.key(VK_F2)
    assert until(renaming)
    user.SendMessageW(name, WM_SETTEXT, 0, C.create_unicode_buffer("a:b"))
    user.PostMessageW(name, WM_KEYDOWN, VK_RETURN, 0)
    assert until(lambda: height() > plain) and renaming(), "ACT-4: 使えない名前の理由が出ない"
    press(app.list, 5 << 16 | 20, WM_RBUTTONDOWN)
    press(app.list, 5 << 16 | 20, WM_RBUTTONUP)
    app.choose("M")
    assert until(lambda: height() == plain) and renaming(), "ACT-4: 名前の入力を始め直しても、前の理由が残る"
    user.SendMessageW(name, WM_SETTEXT, 0, C.create_unicode_buffer("a:b"))
    user.PostMessageW(name, WM_KEYDOWN, VK_RETURN, 0)
    assert until(lambda: height() > plain)
    user.PostMessageW(name, WM_KEYDOWN, VK_ESCAPE, 0)
    assert until(lambda: not renaming() and height() == plain), "ACT-4: 名前の入力をやめても理由が残る"
    strip = lambda: (image := capture(app.bar))[2][-round(30 * scale) * image[0] * 4:]
    app.key(VK_F2)
    assert until(renaming)
    user.SendMessageW(name, WM_SETTEXT, 0, C.create_unicode_buffer("a:b"))
    user.PostMessageW(name, WM_KEYDOWN, VK_RETURN, 0)
    assert until(lambda: height() > plain)
    problem = strip()
    press(app.list, 5 << 16 | 20, WM_RBUTTONDOWN)
    press(app.list, 5 << 16 | 20, WM_RBUTTONUP)
    app.choose("3")
    assert until(lambda: strip() != problem) and renaming(), "EXC-3: 使えない名前の理由が、除外の案内を隠す"
    user.PostMessageW(name, WM_KEYDOWN, VK_ESCAPE, 0)
    assert until(lambda: not renaming() and not app.items()), "EXC-3: 名前の入力をやめても除外が反映されない"
    app.control(ord("Z"), 0x1A)
    assert until(lambda: app.items() and height() == plain), "EXC-4: 取り消せない"
    app.key(VK_F2)
    assert until(renaming)
    press(app.bar, icon)
    assert until(opened) and not renaming(), "HLP-2: 名前を変える欄が残り、Esc がヘルプに届かない"
    app.key(VK_ESCAPE)
    assert until(closed)
    app.key(VK_F2)
    assert until(renaming)
    user.PostMessageW(user.GetDlgItem(app.bar, 102), WM_KEYDOWN, VK_F1, 0)
    assert until(opened), "HLP-2: 名前を変える欄での F1 で開かない"
    app.key(VK_ESCAPE)
    assert until(closed)
    app.key(VK_F1)
    assert until(opened)
    shoot(app.bar, "opened")
    assert user.SendMessageW(window, WM_MOUSEACTIVATE, app.bar, 1) == MA_NOACTIVATE, "HLP-2: 入力欄の選択が移る"
    press(window, 50 << 16 | 50)
    assert not until(closed, 0.3), "HLP-3: ヘルプの中のクリックで閉じた"
    user.PostMessageW(app.bar, WM_HOTKEY, 1, 0)
    assert until(lambda: not app.visible() and closed()), "HLP-3: 検索バーを閉じてもヘルプが残る"


def scene_font():
    """FNT-1〜FNT-6：検索バーと一覧のフォント"""
    put("ほげ.txt", "ほげ ふが gjpqy.txt")
    face = lambda name, bar, size: f'[bar_font]\nface = "{name}"\nsize = {bar}\n[list_font]\nface = "{name}"\nsize = {size}\n'

    def write(fonts):
        configure(top='close_on_blur = false\ncolor = "dark"')
        with (DATA / "settings.toml").open("a", encoding="utf-8") as file:
            file.write(fonts)

    def check(app, bar, row, name):
        scale, near = app.scale(), lambda value, expected: abs(value - expected * app.scale()) <= 2
        area, edit = area_of(app.bar), area_of(app.edit)
        height = lambda: area_of(app.list).top - area_of(app.bar).top
        item = lambda: user.SendMessageW(app.list, LB_GETITEMHEIGHT, 0, None)
        assert until(lambda: near(height(), bar) and near(item(), row + 10)), f"{name}: {height()}、{item()} != {bar}、{row + 10}（拡大率 {scale}）"
        area, edit = area_of(app.bar), area_of(app.edit)
        assert near(area.top + bar * scale - edit.bottom, 13), f"{name}: 下線の場所がない"

    write(face("Yu Gothic UI", 300, 200))
    app = App().ready()
    app.show()
    app.type("ほげ -ぴよ")
    assert until(lambda: len(app.items()) == 2)
    check(app, 85, 70, "FNT-4")
    assert until(lambda: app.marks()[1]), "FNT-4: 大きな文字で下線が出ない"
    shoot(app.bar, "large")
    app.key(VK_F1)
    assert until(app.help)
    window = user.FindWindowExW(None, None, "alcedo-help", None)
    assert area_of(window).top >= area_of(app.list).top, "FNT-4: ヘルプが検索バーに重なる"
    app.key(VK_ESCAPE)
    assert until(lambda: not app.help())

    form = app.settings()
    assert (form.text(BAR_FONT), form.text(LIST_FONT)) == ("Yu Gothic UI 30pt", "Yu Gothic UI 20pt")
    form.click(FONT_RESET)
    assert (form.text(BAR_FONT), form.text(LIST_FONT)) == ("Yu Gothic UI 16.5pt", "Yu Gothic UI 12pt"), "FNT-5"
    check(app, 85, 70, "FNT-2: 保存の前に変わった")
    time.sleep(0.5)
    shoot(form.window, "form")
    form.click(SAVE)
    check(app, 58, 42, "FNT-2、FNT-5")
    assert saved()["bar_font"] == {"face": "Yu Gothic UI", "size": 165}

    def choose(button, size):
        """フォントの選択画面での、大きさの変更と決定"""
        user.PostMessageW(form.part(button), BM_CLICK, 0, 0)
        found = lambda: user.FindWindowExW(None, None, "#32770", None)
        assert until(found), "FNT-1: フォントの選択画面が開かない"
        dialog = found()
        part = lambda number: user.GetDlgItem(dialog, number)
        assert until(lambda: part(0x472) and read_text(part(0x472))), "FNT-1: 選択画面に大きさが出ない"
        shoot(dialog, f"dialog-{button}")
        before = read_text(part(0x470)), read_text(part(0x472))
        if size:
            user.SendMessageW(part(0x472), WM_SETTEXT, 0, C.create_unicode_buffer(size))
        user.PostMessageW(part(1), BM_CLICK, 0, 0)
        assert until(lambda: not user.IsWindow(W.HWND(dialog))), "FNT-1: 選択画面が閉じない"
        return before

    assert choose(BAR_FONT_CHANGE, None) == ("Yu Gothic UI", "17"), "FNT-1: 選択画面に今のフォントが出ない"
    assert choose(LIST_FONT_CHANGE, None) == ("Yu Gothic UI", "12"), "FNT-1: 選択画面に今のフォントが出ない"
    assert (form.text(BAR_FONT), form.text(LIST_FONT)) == ("Yu Gothic UI 16.5pt", "Yu Gothic UI 12pt"), f"FNT-1: 変えずに決めると値が変わる：{form.text(BAR_FONT)}、{form.text(LIST_FONT)}"
    choose(BAR_FONT_CHANGE, "20")
    choose(LIST_FONT_CHANGE, "9")
    assert until(lambda: (form.text(BAR_FONT), form.text(LIST_FONT)) == ("Yu Gothic UI 20pt", "Yu Gothic UI 9pt")), f"FNT-1: {form.text(BAR_FONT)}"
    form.click(SAVE)
    check(app, 65, 31, "FNT-1、FNT-4")
    form.close()
    App("--quit").exited()
    assert app.exited()

    write(face("No Such Font", 100, 80))
    app = App().ready()
    app.show()
    app.type("ほげ -ぴよ")
    assert until(lambda: len(app.items()) == 2)
    check(app, 44, 28, "FNT-4、FNT-6")
    shoot(app.bar, "small")
    form = app.settings()
    form.click(SAVE)
    assert saved()["bar_font"] == {"face": "No Such Font", "size": 100}, "FNT-6: 設定が残らない"


def scene_open():
    """BAR-4、BAR-8、FND-3：開く操作とその失敗、履歴、アプリ"""
    script = 'CreateObject("Scripting.FileSystemObject").CreateTextFile(WScript.ScriptFullName & ".opened").Close'
    put("alcedomark-a.vbs", "alcedomark-b.vbs", text=script)
    os.utime(FILES / "alcedomark-b.vbs", (1e9, 1e9))
    configure()
    app = App().ready()
    app.show()
    app.finds("alcedomark", ["alcedomark-a.vbs", "alcedomark-b.vbs"])
    app.key(VK_DOWN)
    app.key(VK_RETURN)
    assert until((FILES / "alcedomark-b.vbs.opened").exists), "BAR-4: 選んだファイルを開かない"
    assert not (FILES / "alcedomark-a.vbs.opened").exists() and until(lambda: not app.visible())
    assert until((DATA / "history.toml").exists), "FND-3: 履歴を保存していない"
    app.show()
    app.finds("alcedomark", ["alcedomark-b.vbs", "alcedomark-a.vbs"])
    height = user.SendMessageW(app.list, LB_GETITEMHEIGHT, 0, None)
    place = height + height // 2 << 16 | 20
    user.PostMessageW(app.list, WM_LBUTTONDOWN, 0, place)
    app.finds("alcedomark-b", ["alcedomark-b.vbs"])
    user.PostMessageW(app.list, WM_LBUTTONUP, 0, place)
    assert until((FILES / "alcedomark-a.vbs.opened").exists), "BAR-4: 押した後に結果が変わると、押したものと別のものを開く"
    assert until(lambda: not app.visible())
    app.show()
    (FILES / "alcedomark-a.vbs.opened").unlink()
    app.finds("alcedomark-a", ["alcedomark-a.vbs"])
    row, above = height // 2 << 16 | 20, 0xFFFB0014
    for message, at in [(WM_LBUTTONDOWN, row), (WM_LBUTTONUP, above), (WM_LBUTTONUP, row)]:
        user.PostMessageW(app.list, message, 0, at)
    assert not until((FILES / "alcedomark-a.vbs.opened").exists, 1) and app.visible(), "BAR-4: 一覧の外で離すと開く"
    app.key(VK_ESCAPE)
    assert until(lambda: not app.visible())
    app.show()
    app.type("メモ帳")
    if until(lambda: "メモ帳" in list_items(app.list), 3):
        assert list_items(app.list)[0] == "メモ帳", "FND-3: アプリが上に並ばない"
        shoot(app.bar, "app")
        app.key(ord("X"), WM_SYSKEYDOWN)
        popup = lambda: user.FindWindowExW(None, None, "#32768", None)
        shown = lambda: user.IsWindowVisible(W.HWND(popup()))
        assert until(shown), "メニューが現れない"
        second = C.create_unicode_buffer(100)
        user.GetMenuStringW(W.HMENU(user.SendMessageW(popup(), 0x1E1, 0, None)), 1, second, 100, 0x400)
        assert second.value.startswith("名前をコピー"), f"ACT-1: アプリのメニューに「名前をコピー」がない：{second.value}"
        press = lambda: user.PostMessageW(app.bar, WM_KEYDOWN, VK_ESCAPE, 0)
        assert repeat(press, lambda: not shown()), "メニューが閉じない"
    else:
        raise AssertionError(f"FND-1: アプリが見つからない：{app.items()}")
    (FILES / "alcedomark-a.vbs").unlink()
    app.finds("alcedomark-a", ["alcedomark-a.vbs"])
    app.key(VK_RETURN)
    assert until(lambda: "「alcedomark-a.vbs」を開けません" in TRAY.notice), "BAR-8: 開けないことを通知しない"
    put("link.vbs", text=f'Set link = CreateObject("WScript.Shell").CreateShortcut("{TOP}\\alcedolost.lnk")\n'
                         f'link.TargetPath = "{TOP}\\none.exe"\nlink.Save')
    subprocess.run(["cscript.exe", "//nologo", FILES / "link.vbs"], check=True)
    app.settings().click(UPDATE)
    app.reopen()
    assert repeat(lambda: app.type("alcedolost"), app.items), "リンク切れのショートカットが見つからない"
    app.key(VK_RETURN)
    assert until(lambda: "「alcedolost.lnk」を開けません：リンク先" in TRAY.notice), f"BAR-8: リンク切れを通知しない：{TRAY.notice}"


def scene_stay():
    """CLS-1〜CLS-3：操作の後に残した検索バーと、ほかのウィンドウへの切り替え"""
    put("alcedomark-a.vbs")
    configure(top='close_after = "never"')
    app = App().ready()
    app.show()
    app.finds("alcedomark", ["alcedomark-a.vbs"])
    leave = lambda: user.SendMessageW(app.bar, WM_ACTIVATE, 0, None)

    def operate():
        user.SendMessageW(app.bar, WM_ACTIVATE, 1, None)
        user.SendMessageW(app.edit, WM_KEYDOWN, VK_RETURN, None)
        assert app.visible(), "CLS-1: 残す設定なのに、操作の後に閉じた"

    operate()
    leave()
    assert app.visible(), "CLS-3: 操作の直後に前面を離れた検索バーが閉じた"
    leave()
    assert not app.visible(), "CLS-3: 操作が前に出した後の切り替えでも残る"
    app.show()
    app.finds("alcedomark", ["alcedomark-a.vbs"])
    operate()
    time.sleep(10.2)
    assert app.visible()
    leave()
    assert not app.visible(), "CLS-2: 操作から 10 秒を過ぎた切り替えで閉じない"


def scene_misread():
    """ACT-9：Windows が別のものと取り違える名前の、開く操作、表示、削除"""
    script = 'CreateObject("Scripting.FileSystemObject").CreateTextFile(WScript.ScriptFullName & ".opened").Close'
    put("alcedomark-a.vbs", "alcedomark-b.vbs", "資料/alcedomark-c.vbs", text=script)
    whole = lambda name: f"\\\\?\\{FILES}\\{name}"
    os.mkdir(whole("資料."))
    for name in ["alcedomark-a.vbs.", "alcedomark-b.vbs ", "資料.\\alcedomark-c.vbs"]:
        Path(whole(name)).write_text(script, encoding="utf-8")
    listed = lambda: sorted(f"{folder}\\{name}" for folder, folders, names in os.walk(whole("")) for name in folders + names)
    before = listed()
    configure(top='close_after = "never"')
    app = App().ready()
    app.show()
    for text, name in [("a.vbs.", "alcedomark-a.vbs."), ('"b.vbs "', "alcedomark-b.vbs "), ("資料. mark-c", "資料.\\alcedomark-c.vbs")]:
        app.finds(text, [name])
        for operation, act in [
            ("開けません", lambda: app.key(VK_RETURN)),
            ("表示できません", lambda: app.control(VK_RETURN)),
            ("削除できません", lambda: app.key(0x2E, WM_SYSKEYDOWN)),
        ]:
            TRAY.notice = ""
            act()
            refused = lambda: operation in TRAY.notice and "末尾にピリオドか空白" in TRAY.notice
            assert until(refused), f"ACT-9: {name} を断らない（{operation}）：{TRAY.notice}"
    assert listed() == before, f"ACT-9: 別のものを操作した：{set(listed()) ^ set(before)}"


def scene_rename():
    """ACT-4：名前の入力中の、一覧のスクロールと別の行のクリック"""
    names = [f"alcedomark-{at:02}.txt" for at in range(30)]
    put(*names)
    for age, name in enumerate(names):
        os.utime(FILES / name, (2e9 - age, 2e9 - age))
    configure(top='close_after = "never"')
    app = App().ready()
    name = user.GetDlgItem(app.bar, 102)
    renaming = lambda: user.GetWindowLongW(W.HWND(name), -16) & 0x10000000
    app.show()
    app.finds("alcedomark", names)

    def start():
        app.key(VK_F2)
        assert until(renaming), "ACT-4: 名前の入力が始まらない"
        user.SendMessageW(name, WM_SETTEXT, 0, C.create_unicode_buffer("alcedomark-new.txt"))

    wheel = lambda step: user.SendMessageW(app.list, 0x20A, step << 16 & 0xFFFFFFFF, None)
    start()
    wheel(120)
    assert renaming(), "ACT-4: 一覧が動かないのに、名前の入力をやめた"
    wheel(-120)
    assert not renaming(), "ACT-4: ホイールで一覧が動いても、名前の入力欄が残る"
    wheel(120)
    start()
    user.SendMessageW(app.list, 0x115, 3, None)
    assert not renaming(), "ACT-4: スクロールバーで一覧が動いても、名前の入力欄が残る"
    user.SendMessageW(app.list, 0x115, 2, None)
    row = user.SendMessageW(app.list, LB_GETITEMHEIGHT, 0, None)
    chosen = lambda: user.SendMessageW(app.list, LB_GETCURSEL, 0, None)
    for at, message in [(1, WM_RBUTTONDOWN), (2, WM_LBUTTONDOWN)]:
        start()
        user.SendMessageW(app.list, message, 0, row * (at - 1) + 5 << 16 | 20)
        assert renaming(), "ACT-4: 同じ行のクリックで名前の入力をやめた"
        user.SendMessageW(app.list, message, 0, row * at + 5 << 16 | 20)
        assert not renaming() and chosen() == at, f"ACT-4: 別の行をクリックしても、名前の入力欄が残る：{chosen()}"
    assert app.visible() and sorted(os.listdir(FILES)) == names, "ACT-4: やめたのに名前を変えた"


def scene_copy():
    """BAR-6：パスのコピー"""
    put("alcedomark-b.vbs")
    configure()
    app = App().ready()
    app.show()
    app.finds("alcedomark", ["alcedomark-b.vbs"])
    app.key(ord("C"), WM_SYSKEYDOWN)
    assert until(lambda: not app.visible())
    assert until(lambda: user.OpenClipboard(None))
    place = user.GetClipboardData(13)
    copied = C.wstring_at(kernel.GlobalLock(place)) if place else ""
    user.CloseClipboard()
    assert copied == f"{TOP}\\alcedomark-b.vbs", f"BAR-6: コピーした内容が違う：{copied}"


def scene_exclude():
    """EXC-2〜EXC-4、EXC-14：除外の追加と取り消し、前後の空白"""
    put("work/log/a.txt", "log/b.txt", "log/c.txt", "d.txt")
    put("\u3000資料/控え.dat", "資料/\u3000控え.dat", "資料/控え.dat")
    configure()
    app = App().ready()
    app.show()
    app.type("txt")
    assert until(lambda: len(app.items()) == 4)
    app.type("b.txt")
    assert until(lambda: app.items() == [f"{TOP}\\log\\b.txt"])
    app.key(ord("X"), WM_SYSKEYDOWN)
    app.choose("2")
    assert until(lambda: app.items() == []), "EXC-3: 除外が反映されない"
    assert saved()["rules"]["folder_names"] == ["log"], "EXC-3: 除外を保存していない"
    shoot(app.bar, "excluded")
    restored = lambda: app.items() == [f"{TOP}\\log\\b.txt"]
    app.control(ord("Z"), 0x1A, held=True)
    assert until(restored), "EXC-4: 取り消せない"
    assert read_text(app.edit) == "b.txt", "EXC-4: 検索の文字まで元に戻った"
    assert saved()["rules"]["folder_names"] == [], "EXC-4: 取り消しを保存していない"
    user.PostMessageW(app.list, WM_RBUTTONDOWN, 0, 5 << 16 | 20)
    user.PostMessageW(app.list, WM_RBUTTONUP, 0, 5 << 16 | 20)
    app.choose("1")
    app.type("txt")
    assert until(lambda: sorted(app.items()) == [f"{TOP}\\d.txt", f"{TOP}\\work\\log\\a.txt"]), "EXC-2: 右クリックで除外できない"
    app.key(ord("X"), WM_SYSKEYDOWN)
    shown = lambda: user.IsWindowVisible(W.HWND(user.FindWindowExW(None, None, "#32768", None)))
    assert until(shown), "メニューが現れない"
    user.PostMessageW(app.bar, WM_ACTIVATE, 0, 0)
    assert repeat(lambda: user.PostMessageW(app.bar, WM_KEYDOWN, VK_ESCAPE, 0), lambda: not shown()), "メニューが閉じない"
    assert until(lambda: not app.visible()), "CLS-2: メニューの表示中に前面を離れた検索バーが閉じない"

    form = app.settings()
    for kind, text, count, listed in [(0, " \u3000資料 ", 2, "フォルダー名：\u3000資料"), (3, " \u3000控え* ", 1, "ファイル名：\u3000控え*")]:
        form.choose_kind(kind)
        form.write(TEXT, text)
        assert until(lambda: f" {count} 件" in form.text(COUNT)), f"EXC-14: 減る件数が違う：{form.text(COUNT)}"
        form.click(EXCLUSION_ADD)
        assert list_items(form.part(EXCLUSIONS))[-1] == listed, f"EXC-14: {list_items(form.part(EXCLUSIONS))}"
    form.click(SAVE)
    app.reopen()
    app.type("dat")
    assert until(lambda: app.items() == [f"{TOP}\\資料\\控え.dat"]), f"EXC-14: 除外したものが違う：{app.items()}"


def scene_settings():
    """EXC-5、EXC-6、SET-1、SET-2、SET-4、SET-6、BAR-13：設定画面"""
    put("log/b.txt", "keep.txt")
    configure(folder_names=["log"])
    app = App().ready()
    form = app.settings()
    assert list_items(form.part(ROOTS)) == [TOP] and form.text(OTHER_INTERVAL) == "60"
    assert until(lambda: "3 件" in form.text(STATUS)), f"SET-1: 状態が出ない：{form.text(STATUS)}"
    assert form.text(HOTKEY).startswith("Ctrl + Alt + Shift + F")
    time.sleep(0.5)
    shoot(form.window, "form")
    user.SendMessageW(form.part(EXCLUSIONS), LB_SETCURSEL, 0, None)
    form.click(EXCLUSION_REMOVE)
    form.click(SAVE)
    assert form.text(MESSAGE) == "保存しました。" and saved()["rules"]["folder_names"] == []
    app.show()
    app.type("b.txt")
    assert until(lambda: app.items() == [f"{TOP}\\log\\b.txt"]), "EXC-5: 更新が始まらない"
    app.key(ord("X"), WM_SYSKEYDOWN)
    app.choose("2")
    assert until(lambda: "フォルダー名：log" in list_items(form.part(EXCLUSIONS))), "EXC-3: 開いている設定画面に出ない"
    app.control(ord("Z"), 0x1A)
    assert until(lambda: list_items(form.part(EXCLUSIONS)) == []), "EXC-4: 開いている設定画面に残る"
    form.choose_kind(0)
    form.write(TEXT, "log")
    form.click(EXCLUSION_ADD)
    found = lambda: app.items() == [f"{TOP}\\log\\b.txt"]
    app.reopen()
    app.type("b.txt")
    assert until(found), f"検索し直しても出ない：{app.items()}"
    app.key(ord("X"), WM_SYSKEYDOWN)
    app.choose("2")
    assert until(lambda: app.items() == [])
    app.control(ord("Z"), 0x1A)
    assert until(found)
    assert list_items(form.part(EXCLUSIONS)) == ["フォルダー名：log"], "EXC-4: 取り消すと、未保存の除外まで消える"
    user.SendMessageW(form.part(EXCLUSIONS), LB_SETCURSEL, 0, None)
    form.click(EXCLUSION_REMOVE)
    form.choose_kind(1)
    counted = lambda: form.text(COUNT).startswith("追加すると ") and not form.text(COUNT).startswith("追加すると 0 件")
    for path in [f"{TOP}/log", f"{TOP}/log".replace("\\", "/"), f"{TOP}\\log".replace("\\", "\\\\"), f"{TOP}//log"]:
        form.write(TEXT, "")
        assert until(lambda: form.text(COUNT) == ""), "EXC-6: 入力を消しても件数が残る"
        form.write(TEXT, path)
        assert until(counted), f"EXC-6: 区切りの書き方が違うフォルダーが当たらない：{path}: {form.text(COUNT)}"
    form.write(TEXT, "")
    listed = list_items(form.part(EXCLUSIONS))
    refused = [
        (2, ".", ""),
        (0, "foo*", "使えません"),
        (2, "tar.gz", "「ファイル名」"),
        (0, "build/out", "使えません"),
        (0, "log/", "使えません"),
        (3, "foo/*.txt", "使えません"),
        (2, "a/b", "使えません"),
        (1, f"{TOP}\\*", "使えません"),
        (1, "C:/work/*", "使えません"),
    ]
    for kind, text, said in refused:
        form.choose_kind(kind)
        form.write(TEXT, text)
        form.click(EXCLUSION_ADD)
        assert list_items(form.part(EXCLUSIONS)) == listed, f"EXC-6: 当たらない除外を足した：{text}"
        assert said in form.text(COUNT), f"EXC-6: 断る理由が出ない：{text}: {form.text(COUNT)}"
    form.write(TEXT, "")
    form.choose_kind(3)
    assert until(lambda: "~$*" in form.text(COUNT)), "EXC-6: 書き方の例が出ない"
    form.write(TEXT, "KEEP.*")
    assert until(lambda: "1 件" in form.text(COUNT)), f"EXC-6: ファイル名で減る件数が出ない：{form.text(COUNT)}"
    form.click(EXCLUSION_ADD)
    form.click(SAVE)
    assert saved()["rules"]["file_names"] == ["KEEP.*"] and list_items(form.part(EXCLUSIONS)) == ["ファイル名：KEEP.*"]
    app.reopen()
    app.finds("b.txt", ["log\\b.txt"])
    app.finds("keep", [])
    user.SendMessageW(form.part(EXCLUSIONS), LB_SETCURSEL, 0, None)
    form.click(EXCLUSION_REMOVE)
    form.click(SAVE)
    app.reopen()
    assert repeat(lambda: app.type("keep"), lambda: app.items() == [f"{TOP}\\keep.txt"]), "EXC-5: ファイル名の除外を外せない"
    form.choose_kind(2)
    form.write(TEXT, ".txt")
    assert until(lambda: "2 件" in form.text(COUNT)), f"EXC-6: 減る件数が出ない：{form.text(COUNT)}"
    form.click(EXCLUSION_ADD)
    assert until(lambda: form.text(COUNT) == ""), "EXC-6: 追加した後も件数が残る"
    form.write(OTHER_INTERVAL, "0")
    form.click(SAVE)
    assert "数字" in form.text(MESSAGE) and saved()["rules"]["extensions"] == [], "SET-4: 範囲外の間隔を保存した"
    form.write(OTHER_INTERVAL, "30")
    user.SendMessageW(form.part(44), CB_SETCURSEL, 1, None)
    form.click(STARTUP)
    form.click(SAVE)
    assert saved()["monitor"] == "primary", "BAR-13: モニタの選択を保存しない"
    assert saved()["other_interval"] == 30 and saved()["rules"]["extensions"] == ["txt"]
    app.reopen()
    app.finds("log", ["log"])
    app.type("keep")
    assert until(lambda: app.items() == []), "SET-2: 保存しても反映しない"
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, RUN) as key:
        assert winreg.QueryValueEx(key, NAME)[0] == f'"{EXE}"', "SET-2: 自動起動を登録していない"
    form.click(STARTUP)
    form.click(SAVE)
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, RUN) as key:
        assert NAME not in [winreg.EnumValue(key, at)[0] for at in range(winreg.QueryInfoKey(key)[1])]
    form.close()
    assert (top := app.version()) == f"alcedo v{VERSION}(&V)", f"SET-6: 最上段にバージョンがない：{top}"
    app.choose("Q")
    assert app.exited() and NIM_DELETE in app.tray.calls, "メニューから終了できない"


def scene_places():
    """SET-8〜SET-12、EXC-11、IDX-12：無効な場所、反映の切り替え、表示中の結果"""
    put("log/b.txt", "skip/c.txt", "d.txt")
    roots = [TOP, f"{TOP}\\log", f"{TOP}\\skip"]
    configure(roots, 'close_on_blur = false\ncolor = "dark"', folder_names=["skip"])
    app = App().ready()
    form = app.settings()
    assert list_items(form.part(ROOTS)) == roots, "SET-11: 無効な場所が一覧に出ない"

    def refused(at):
        form.select(ROOTS, at)
        form.click(UPDATE_PLACE)
        return form.text(MESSAGE)

    duplicate = f"「{TOP}」に含まれるため、この指定は使いません。"
    assert refused(1) == duplicate, f"SET-12: 重複した場所を更新した：{form.text(MESSAGE)}"
    assert refused(2) == "除外するフォルダー名「skip」に当たるため、検索しません。", "SET-12: 除外した場所を更新した"
    assert "始めました" in refused(0), "SET-12: 有効な場所を更新しない"
    height = user.SendMessageW(form.part(ROOTS), LB_GETITEMHEIGHT, 0, None)
    for at, expected in [(1, duplicate), (0, "")]:
        user.SendMessageW(form.part(ROOTS), WM_MOUSEMOVE, 0, height * at + height // 2 << 16 | 30)
        assert (tip := app.tip(form.part(ROOTS))) == expected, f"SET-11: 理由が違う：{tip}"
    shoot(form.window, "dark")

    app.show()
    app.type("txt")
    assert until(lambda: len(app.items()) == 2), f"SET-10: 結果が違う：{app.items()}"
    form.choose_kind(0)
    form.write(TEXT, "log")
    form.click(EXCLUSION_ADD)
    form.write(LOCAL_INTERVAL, "0")
    enabled = lambda: bool(user.IsWindowEnabled(W.HWND(form.part(LOCAL_INTERVAL))))
    assert not enabled(), "IDX-12: 検知の設定で、間隔の欄に入力できる"
    form.select(COLOR, 1)
    form.click(SAVE)
    assert form.text(MESSAGE) == "保存しました。", "IDX-12: 使わない間隔のために保存できない"
    assert saved()["rules"]["roots"] == roots, "SET-12: 無効な場所を設定から消した"
    assert saved()["reflect"] == "detect" and saved()["local_interval"] > 0
    assert until(lambda: app.items() == [f"{TOP}\\d.txt"]), f"EXC-11: 表示中の結果が変わらない：{app.items()}"
    form.select(EXCLUSIONS, 0)
    form.click(EXCLUSION_REMOVE)
    assert refused(2) == duplicate, "SET-11: 保存の前に表示が変わらない"
    shoot(form.window, "light")
    form.select(REFLECT, 1)
    assert enabled(), "IDX-12: 間隔の設定で、間隔の欄に入力できない"
    form.click(SAVE)
    assert "数字" in form.text(MESSAGE), "SET-4: 範囲外の間隔を保存した"
    form.write(LOCAL_INTERVAL, "15")
    form.click(SAVE)
    assert (saved()["reflect"], saved()["local_interval"]) == ("interval", 15), "IDX-12: 切り替えを保存しない"
    both = [f"{TOP}\\d.txt", f"{TOP}\\skip\\c.txt"]
    assert until(lambda: sorted(app.items()) == both), f"SET-2: 外した除外の分が出ない：{app.items()}"
    form.write(TEXT, "skip")
    form.click(EXCLUSION_ADD)
    form.click(SAVE)
    assert until(lambda: app.items() == both[:1]), f"EXC-11: 足した除外の分が消えない：{app.items()}"


def scene_detect():
    """IDX-13、IDX-14：実物の NTFS のドライブでの、変更の検知"""
    global TOP
    TOP = str(FILES.resolve())
    configure()
    subprocess.run([EXE.parent / "examples" / "seed.exe", DATA], check=True)
    put("alcedomark-a.txt")
    os.utime(FILES / "alcedomark-a.txt", (1e9, 1e9))
    app = App().ready()
    app.show()
    app.finds("alcedomark", ["alcedomark-a.txt"])
    put("alcedomark-b.txt")
    both = [f"{TOP}\\alcedomark-b.txt", f"{TOP}\\alcedomark-a.txt"]
    assert until(lambda: app.items() == both), f"IDX-13: 開いている間の変更が出ない：{app.items()}"
    chosen = lambda: list_items(app.list)[user.SendMessageW(app.list, LB_GETCURSEL, 0, None)]
    assert chosen() == both[1], f"IDX-13: 選んでいた結果が変わった：{chosen()}"
    app.key(VK_ESCAPE)
    assert until(lambda: not app.visible())
    put("alcedomark-c.txt")
    found = subprocess.run([EXE.with_name("alcedo-cli.exe"), "alcedomark-c"], capture_output=True, text=True, encoding="utf-8")
    assert found.stdout == f"{TOP}\\alcedomark-c.txt\n", f"IDX-14: CLI で直前の変更が出ない：{found}"
    (FILES / "alcedomark-c.txt").rename(FILES / "alcedomark-d.txt")
    app.show()
    app.finds("alcedomark-d", ["alcedomark-d.txt"])
    app.finds("alcedomark-c", [])


def scene_release():
    """SET-14：最新リリースの版の表示"""
    asked = []

    class GitHub(BaseHTTPRequestHandler):
        """最新のリリースへ転送する、偽の GitHub"""

        def do_HEAD(self):
            asked.append(self.path)
            self.send_response(302)
            self.send_header("Location", "https://example.test/alcedo/releases/tag/v99.0.1")
            self.end_headers()

        def log_message(self, *_):
            pass

    server = HTTPServer(("127.0.0.1", 0), GitHub)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    os.environ["ALCEDO_RELEASES"] = f"http://127.0.0.1:{server.server_port}/latest"
    configure()
    app = App().ready()
    assert until(lambda: asked), "SET-14: 最新の版を調べない"
    time.sleep(0.5)
    expected = f"alcedo v{VERSION}（最新リリースは v99.0.1）(&V)"
    assert (top := app.version()) == expected, f"SET-14: 最新の版が出ない：{top}"
    app.choose("Q")
    assert app.exited() and asked == ["/latest"], f"SET-14: 問い合わせが 1 回でない：{asked}"


def scene_failures():
    """IDX-4、IDX-5：更新の失敗と、前回の索引での検索"""
    put("stay.txt")
    configure(roots=[TOP, "C:\\alcedo-none"])
    app = App().ready()
    form = app.settings()
    assert until(lambda: "C:" in form.text(STATUS) and "更新に失敗" in form.text(STATUS)), "IDX-5: 失敗が出ない"
    subprocess.run(["subst", DRIVE, "/d"], check=True)
    form.click(UPDATE)
    assert until(lambda: form.text(STATUS).count("更新に失敗") == 2), f"IDX-4: {form.text(STATUS)}"
    shoot(form.window, "failed")
    app.show()
    app.finds("stay", ["stay.txt"])
    app.tray.act(WM_CONTEXTMENU)
    app.choose("Q")
    assert app.exited()
    again = App().ready()
    again.show()
    again.finds("stay", ["stay.txt"])


def scene_tray():
    """SET-17：通知領域への登録のやり直し"""
    configure()
    TRAY.refuses = True
    app = App().ready()
    app.show()
    app.key(VK_ESCAPE)
    assert until(lambda: not app.visible())
    TRAY.refuses = False
    assert not until(lambda: TRAY.calls, 1), f"LOD-1: 検索バーを閉じている間に登録をやり直した：{TRAY.calls}"
    app.show()
    assert until(lambda: NIM_ADD in TRAY.calls), "SET-17: 検索バーを開いても登録をやり直さない"
    app.settings().close()
    app.key(VK_ESCAPE)
    assert until(lambda: not app.visible())
    app.show()
    assert not until(lambda: TRAY.calls.count(NIM_ADD) > 1, 1), "SET-17: 登録できているのに登録し直した"
    user.PostMessageW(app.bar, user.RegisterWindowMessageW("TaskbarCreated"), 0, 0)
    assert until(lambda: TRAY.calls.count(NIM_ADD) == 2), "SET-17: 通知領域が作り直されても登録しない"


def scene_startup():
    """SET-19、SET-20：Windows の側で無効にした自動起動"""

    def registered(path):
        with contextlib.suppress(FileNotFoundError), winreg.OpenKey(winreg.HKEY_CURRENT_USER, path) as key:
            return winreg.QueryValueEx(key, NAME)[0]

    def block():
        with winreg.CreateKey(winreg.HKEY_CURRENT_USER, APPROVED) as key:
            winreg.SetValueEx(key, NAME, 0, winreg.REG_BINARY, bytes([3, *[0] * 11]))

    configure()
    app = App().ready()
    form = app.settings()
    state = lambda: (user.SendMessageW(form.part(STARTUP), BM_GETCHECK, 0, None), "無効" in form.text(STARTUP))
    assert state() == (0, False), f"SET-19: 登録がないのに無効と出る：{form.text(STARTUP)}"
    form.click(STARTUP)
    form.click(SAVE)
    assert registered(RUN) and state() == (1, False)
    form.close()

    block()
    form = app.settings()
    assert state() == (0, True), f"SET-19: 無効と出ない：{form.text(STARTUP)}"
    time.sleep(0.5)
    shoot(form.window, "blocked")
    form.click(SAVE)
    assert registered(APPROVED) and state() == (0, True), "SET-20: 有効にしていないのに、無効を解除した"
    form.click(STARTUP)
    form.click(SAVE)
    assert registered(APPROVED) is None and registered(RUN), "SET-20: 有効にしても、無効のまま残る"
    assert state() == (1, False), f"SET-20: 解除した後も無効と出る：{form.text(STARTUP)}"


def scene_fit():
    """SET-21：作業領域に収まらない設定画面と、Google ドライブの選択画面"""
    os.environ["ALCEDO_GOOGLE_DRIVE"] = DRIVE
    Path(DRIVE, "/", "共有ドライブ", "営業").mkdir(parents=True)
    configure()
    app = App().ready()
    form = app.settings()
    work = W.RECT()
    user.SystemParametersInfoW(0x30, 0, C.byref(work), 0)

    def check(window, size, buttons, name):
        """拡大率 1000% への変更で作業領域に収まり、元の拡大率で元の大きさに戻るかの検査"""
        place = lambda: ((area := area_of(window)).left, area.top, area.right, area.bottom)
        before, dpi = place(), user.GetDpiForWindow(W.HWND(window))
        change_dpi(window, 960, (before[0], before[1], before[0] + size[0] * 10, before[1] + size[1] * 10))
        area = area_of(window)
        assert area.left >= work.left and area.top >= work.top and area.right <= work.right and area.bottom <= work.bottom, \
            f"SET-21: {name}が作業領域からはみ出す：{place()}"
        full = max((area.right - area.left) / (work.right - work.left), (area.bottom - area.top) / (work.bottom - work.top))
        assert full > 0.9, f"SET-21: {name}を必要以上に縮めた：{place()}"
        shoot(window, f"large-{name}")
        ratios = set()
        for button, width in buttons:
            part = area_of(user.GetDlgItem(window, button))
            assert part.right < area.right and part.bottom < area.bottom, f"SET-21: {name}のボタンが画面の外に出る：{button}"
            ratios.add((part.right - part.left) / width)
        assert max(ratios) - min(ratios) < 0.05, f"SET-21: {name}の部品の倍率がそろわない：{ratios}"
        change_dpi(window, dpi, before)
        assert place() == before, f"SET-21: {name}の大きさが元に戻らない：{place()} != {before}"

    check(form.window, (940, 640), [(SAVE, 108), (2, 108), (EXCLUSION_ADD, 158)], "設定画面")
    user.PostMessageW(form.part(16), BM_CLICK, 0, 0)
    google = lambda: user.FindWindowExW(None, None, "alcedo-google", None)
    assert until(lambda: google() and user.IsWindowVisible(W.HWND(google()))), f"選択画面が開かない：{form.text(MESSAGE)}"
    check(google(), (480, 520), [(1, 108), (2, 108), (42, 440)], "選択画面")


def scene_hotkey():
    """SET-3、INS-3：ほかのアプリが使っているキー"""
    configure()
    assert user.RegisterHotKey(None, 1, 7, KEY), C.get_last_error()
    app = App().ready()
    assert until(lambda: "別のキーを選んでください" in TRAY.notice), "SET-3: 通知が出ない"
    form = app.form()
    TRAY.notice = ""
    user.SendMessageW(form.part(HOTKEY), WM_SETFOCUS, 0, None)
    user.SendMessageW(form.part(HOTKEY), WM_KILLFOCUS, 0, None)
    assert TRAY.notice == "", "SET-3: 欄を離れただけで通知した"
    user.UnregisterHotKey(None, 1)
    for index in DATA.glob("index-*.bin"):
        index.unlink()
    app = App("--quit")
    assert app.exited(), "--quit が終わらない"
    assert not user.FindWindowExW(None, None, "alcedo-bar", NAME), "INS-3: --quit で終了しない"
    assert list(DATA.glob("index-*.bin")), "INS-3: 終了のときに索引を保存しない"


def isolate(own_clipboard):
    """見えないデスクトップへの移動

    クリップボードはウィンドウステーションごとに分かれるため、使う場面だけは専用のものを作る。
    専用のウィンドウステーションでは、ショートカットキーを登録できない。
    """
    station = "WinSta0"
    if own_clipboard:
        handle = user.CreateWindowStationW(None, 0, 0x2000000, None)
        assert handle and user.SetProcessWindowStation(handle), C.get_last_error()
        name = C.create_unicode_buffer(128)
        assert user.GetUserObjectInformationW(handle, 2, name, 256, None), C.get_last_error()
        station = name.value
    desktop = user.CreateDesktopW(NAME, None, None, 0, 0x10000000, None)
    assert desktop and user.SetThreadDesktop(desktop), C.get_last_error()
    return desktop, f"{station}\\{NAME}"


def clean(drive, name, work):
    """場面が残した、自動起動の登録、ドライブの割り当て、一時フォルダーの削除

    ドライブ文字が `work` の下の `drive` 以外に割り当てられていれば、ほかのプログラムのものなので解除しない。
    """
    for path in [RUN, APPROVED]:
        with contextlib.suppress(FileNotFoundError), winreg.OpenKey(winreg.HKEY_CURRENT_USER, path, 0, winreg.KEY_SET_VALUE) as key:
            winreg.DeleteValue(key, name)
    with contextlib.suppress(OSError):
        if os.path.samefile(f"{drive}\\", Path(work) / "drive"):
            subprocess.run(["subst", drive, "/d"], capture_output=True)
    shutil.rmtree(work, ignore_errors=True)


def run_scene(letter, name, own_name, folder):
    """1 つの場面の、隔離した実行

    `own_name` は alcedo を見分ける名前、`folder` は作業用の空のフォルダーとする。
    途中で落ちても残らないように、ドライブの割り当てとフォルダーは、呼び出し元の `start_scene` が片付ける。
    """
    global SCENE, KEY, NAME, DATA, FILES, DRIVE, TOP, DESKTOP_HANDLE, DESKTOP, TRAY
    SCENE, NAME = name, own_name
    work = Path(folder)
    DATA, FILES = work / "data", work / "drive" / "files"
    DATA.mkdir()
    FILES.mkdir(parents=True)
    DRIVE = f"{letter}:"
    KEY = 0x87 - (ord("Z") - ord(letter))
    TOP = f"{DRIVE}\\files"
    subprocess.run(["subst", DRIVE, str(work / "drive")], check=True)
    # 空の値は Windows が環境変数ごと消し、本物の GitHub に問い合わせるため、URL でない値で問い合わせを止める。
    os.environ |= {"ALCEDO_NAME": NAME, "ALCEDO_DATA_DIR": str(DATA), "ALCEDO_RELEASES": "none", "ALCEDO_RELEASES_DELAY": "0"}
    DESKTOP_HANDLE, DESKTOP = isolate(name == "copy")
    job = kernel.CreateJobObjectW(None, None)
    limits = C.create_string_buffer(144)
    struct.pack_into("<I", limits, 16, 0x2000)
    assert kernel.SetInformationJobObject(W.HANDLE(job), 9, limits, 144), C.get_last_error()
    assert kernel.AssignProcessToJobObject(W.HANDLE(job), W.HANDLE(-1)), C.get_last_error()
    TRAY = Tray()
    try:
        globals()[f"scene_{name}"]()
    finally:
        App("--quit").exited()


def start_scene(name, letters):
    """1 つの場面の、別のプロセスでの実行と後片付け。終了コードと出力を返す"""
    letter = letters.get()
    own_name, work = f"alcedo-test-{name}-{os.getpid()}", tempfile.mkdtemp(prefix="alcedo-e2e-")
    process = subprocess.Popen([sys.executable, __file__, "--scene", letter, name, own_name, work], stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace")
    try:
        output = process.communicate(timeout=60)[0]
        return process.returncode, output
    except subprocess.TimeoutExpired:
        process.kill()
        return 1, f"{process.communicate()[0]}60 秒を過ぎても終わらないため、止めた"
    finally:
        process.kill()
        process.wait()
        clean(f"{letter}:", own_name, work)
        letters.put(letter)


def main():
    """すべての場面の並行した実行。同時に動かす数は、空いているドライブ文字の数までとする"""
    scenes = [name.removeprefix("scene_") for name in globals() if name.startswith("scene_")]
    if unknown := [name for name in sys.argv[1:] if name not in scenes]:
        sys.exit(f"場面がない：{'、'.join(unknown)}（ある場面：{'、'.join(scenes)}）")
    scenes = [name for name in scenes if not sys.argv[1:] or name in sys.argv[1:]]
    drives = kernel.GetLogicalDrives()
    letters = queue.SimpleQueue()
    for at in range(25, 3, -1):
        if not drives >> at & 1:
            letters.put(chr(65 + at))
    if letters.empty():
        sys.exit("空いているドライブ文字がない")
    failed = 0
    pool = ThreadPoolExecutor(letters.qsize())
    try:
        for name, (code, output) in zip(scenes, pool.map(lambda name: start_scene(name, letters), scenes), strict=True):
            failed += code != 0
            print(f"{'NG' if code else 'OK'} {name}: {globals()[f'scene_{name}'].__doc__}")
            if code:
                print(output)
    finally:
        pool.shutdown(cancel_futures=True)
    print(f"{len(scenes)} 場面のうち {failed} 場面が失敗")
    return failed != 0


if __name__ == "__main__":
    if sys.argv[1:2] == ["--scene"]:
        run_scene(*sys.argv[2:])
    else:
        sys.exit(main())
