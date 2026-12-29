"""黒い窓(コンソール)で動かしたとき、**窓に実際に出た文字**を読む(Windows の確かめ用)

    python tools/console_text.py <出力ファイル> <cmd に渡す1行>

ファイルへ受けた出力と、窓に出る文字は、Windows では別の道を通る(窓には、Python は文字のまま、
bat の echo は窓のコードページで出す)。日本語の Windows と同じコードページ 932 の窓で、化けていないかを見るため、
新しい窓(CREATE_NEW_CONSOLE)でこの道具を起こし、終わったあとの窓の中身をそのまま書き出す。
"""
from __future__ import annotations

import ctypes
import json
import subprocess
import sys
from ctypes import wintypes


class Info(ctypes.Structure):
    _fields_ = [("size", wintypes._COORD), ("cursor", wintypes._COORD), ("attributes", wintypes.WORD),
                ("window", wintypes.SMALL_RECT), ("largest", wintypes._COORD)]


def screen() -> list:
    k = ctypes.WinDLL("kernel32", use_last_error=True)
    k.CreateFileW.restype = wintypes.HANDLE
    k.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID, wintypes.DWORD,
                              wintypes.DWORD, wintypes.HANDLE]
    k.GetConsoleScreenBufferInfo.argtypes = [wintypes.HANDLE, ctypes.POINTER(Info)]
    k.ReadConsoleOutputCharacterW.argtypes = [wintypes.HANDLE, wintypes.LPWSTR, wintypes.DWORD, wintypes._COORD,
                                              ctypes.POINTER(wintypes.DWORD)]
    handle = k.CreateFileW("CONOUT$", 0xC0000000, 3, None, 3, 0, None)
    info = Info()
    if not k.GetConsoleScreenBufferInfo(handle, ctypes.byref(info)):
        raise ctypes.WinError(ctypes.get_last_error())
    width, lines = info.size.X, []
    for y in range(info.cursor.Y + 1):
        text, got = ctypes.create_unicode_buffer(width + 1), wintypes.DWORD()
        k.ReadConsoleOutputCharacterW(handle, text, width, wintypes._COORD(0, y), ctypes.byref(got))
        lines.append(text[:got.value].rstrip(" \0"))
    return lines


def main() -> int:
    out, line = sys.argv[1:3]
    code = subprocess.run('cmd.exe /d /s /c "%s"' % line).returncode
    result = {"code": code, "codepage": ctypes.windll.kernel32.GetConsoleOutputCP(), "lines": screen()}
    with open(out, "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False)
    return 0


if __name__ == "__main__":
    sys.exit(main())
