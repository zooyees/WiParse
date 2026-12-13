"""Exercise a release GUI executable's isolated Windows Save As dialog on its own HWND."""
import argparse
import ctypes
from ctypes import wintypes
import json
from pathlib import Path
import subprocess
import tempfile
import time


def verify(exe, folder, select):
    user = ctypes.WinDLL("user32", use_last_error=True)
    callback = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    user.EnumWindows.argtypes = (callback, wintypes.LPARAM)
    user.GetWindowThreadProcessId.argtypes = (wintypes.HWND, ctypes.POINTER(wintypes.DWORD))
    user.GetClassNameW.argtypes = (wintypes.HWND, wintypes.LPWSTR, ctypes.c_int)
    user.GetDlgItem.argtypes = (wintypes.HWND, ctypes.c_int)
    user.GetDlgItem.restype = wintypes.HWND
    user.IsWindowVisible.argtypes = (wintypes.HWND,)
    user.IsWindowEnabled.argtypes = (wintypes.HWND,)
    user.PostMessageW.argtypes = (wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM)
    path = folder / "四通道测试.isf"
    p = subprocess.Popen([exe, "--wiparse-internal-scope-save-dialog", "TEKTRONIX",
                          str(folder), path.name, "isf"], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    windows = []

    @callback
    def find(hwnd, _):
        pid = wintypes.DWORD()
        user.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        if pid.value == p.pid:
            cls = ctypes.create_unicode_buffer(128)
            user.GetClassNameW(hwnd, cls, len(cls))
            if cls.value == "#32770" and user.IsWindowVisible(hwnd) and user.IsWindowEnabled(user.GetDlgItem(hwnd, 1)):
                windows.append(hwnd)
        return True

    try:
        end = time.monotonic() + 20
        while not windows and p.poll() is None and time.monotonic() < end:
            user.EnumWindows(find, 0)
            time.sleep(0.1)
        if not windows:
            raise RuntimeError(f"no helper dialog, exit={p.poll()}")
        button = 1 if select else 2
        time.sleep(0.6)
        print("Testing selection" if select else "Testing cancellation", flush=True)
        if select:
            user.PostMessageW(user.GetDlgItem(windows[0], button), 0xF5, 0, 0)  # BM_CLICK
        else:
            user.PostMessageW(windows[0], 0x10, 0, 0)  # WM_CLOSE
        out, err = p.communicate(timeout=15)
        if p.returncode != 0:
            raise RuntimeError(f"helper exited {p.returncode}: {err!r}")
        words = json.loads(out)
        if select:
            decoded = b"".join(v.to_bytes(2, "little") for v in words).decode("utf-16-le")
            assert Path(decoded).resolve() == path.resolve(), decoded
        else:
            assert words is None, words
        assert not path.exists(), "helper must not write waveform data"
    finally:
        if p.poll() is None:
            p.kill()
            p.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("exe", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        for select in [False, True]:
            verify(str(args.exe.resolve()), Path(tmp), select)
    print("PASS: cancel and select through the packaged Windows dialog")
