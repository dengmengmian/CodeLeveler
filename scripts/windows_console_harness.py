"""Real Windows console harness for the qualification runner.

Starts a console child in its own console, attaches to that console, sets the
requested buffer/window size before the child renders, drives real keyboard
input records, and reads the real console screen buffer. No VT emulation and
no test backend.
"""

from __future__ import annotations

import argparse
import ctypes
import re
import sys
import time
from ctypes import wintypes
from pathlib import Path

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
user32 = ctypes.WinDLL("user32", use_last_error=True)

CREATE_NEW_CONSOLE = 0x00000010
CREATE_UNICODE_ENVIRONMENT = 0x00000400
GENERIC_READ = 0x80000000
GENERIC_WRITE = 0x40000000
FILE_SHARE_READ = 0x00000001
FILE_SHARE_WRITE = 0x00000002
OPEN_EXISTING = 3
INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value
WAIT_OBJECT_0 = 0
WAIT_TIMEOUT = 0x102
KEY_EVENT = 0x0001
SHIFT_PRESSED = 0x0010
LEFT_CTRL_PRESSED = 0x0008
VK_RETURN = 0x0D
VK_ESCAPE = 0x1B
VK_TAB = 0x09
VK_BACK = 0x08


class COORD(ctypes.Structure):
    _fields_ = [("X", ctypes.c_short), ("Y", ctypes.c_short)]


class SMALL_RECT(ctypes.Structure):
    _fields_ = [
        ("Left", ctypes.c_short),
        ("Top", ctypes.c_short),
        ("Right", ctypes.c_short),
        ("Bottom", ctypes.c_short),
    ]


class CONSOLE_SCREEN_BUFFER_INFO(ctypes.Structure):
    _fields_ = [
        ("dwSize", COORD),
        ("dwCursorPosition", COORD),
        ("wAttributes", wintypes.WORD),
        ("srWindow", SMALL_RECT),
        ("dwMaximumWindowSize", COORD),
    ]


class KEY_EVENT_RECORD(ctypes.Structure):
    _fields_ = [
        ("bKeyDown", wintypes.BOOL),
        ("wRepeatCount", wintypes.WORD),
        ("wVirtualKeyCode", wintypes.WORD),
        ("wVirtualScanCode", wintypes.WORD),
        ("UnicodeChar", wintypes.WCHAR),
        ("dwControlKeyState", wintypes.DWORD),
    ]


class _INPUT_UNION(ctypes.Union):
    _fields_ = [("KeyEvent", KEY_EVENT_RECORD)]


class INPUT_RECORD(ctypes.Structure):
    _fields_ = [("EventType", wintypes.WORD), ("Event", _INPUT_UNION)]


class STARTUPINFOW(ctypes.Structure):
    _fields_ = [
        ("cb", wintypes.DWORD),
        ("lpReserved", wintypes.LPWSTR),
        ("lpDesktop", wintypes.LPWSTR),
        ("lpTitle", wintypes.LPWSTR),
        ("dwX", wintypes.DWORD),
        ("dwY", wintypes.DWORD),
        ("dwXSize", wintypes.DWORD),
        ("dwYSize", wintypes.DWORD),
        ("dwXCountChars", wintypes.DWORD),
        ("dwYCountChars", wintypes.DWORD),
        ("dwFillAttribute", wintypes.DWORD),
        ("dwFlags", wintypes.DWORD),
        ("wShowWindow", wintypes.WORD),
        ("cbReserved2", wintypes.WORD),
        ("lpReserved2", ctypes.c_void_p),
        ("hStdInput", ctypes.c_void_p),
        ("hStdOutput", ctypes.c_void_p),
        ("hStdError", ctypes.c_void_p),
    ]


class PROCESS_INFORMATION(ctypes.Structure):
    _fields_ = [
        ("hProcess", ctypes.c_void_p),
        ("hThread", ctypes.c_void_p),
        ("dwProcessId", wintypes.DWORD),
        ("dwThreadId", wintypes.DWORD),
    ]


def _bind():
    h = ctypes.c_void_p
    kernel32.CreateProcessW.argtypes = [
        wintypes.LPCWSTR,
        wintypes.LPWSTR,
        ctypes.c_void_p,
        ctypes.c_void_p,
        wintypes.BOOL,
        wintypes.DWORD,
        ctypes.c_void_p,
        wintypes.LPCWSTR,
        ctypes.POINTER(STARTUPINFOW),
        ctypes.POINTER(PROCESS_INFORMATION),
    ]
    kernel32.CreateProcessW.restype = wintypes.BOOL
    for name, args, restype in [
        ("FreeConsole", [], wintypes.BOOL),
        ("AttachConsole", [wintypes.DWORD], wintypes.BOOL),
        ("CloseHandle", [h], wintypes.BOOL),
        ("WaitForSingleObject", [h, wintypes.DWORD], wintypes.DWORD),
        ("GetExitCodeProcess", [h, ctypes.POINTER(wintypes.DWORD)], wintypes.BOOL),
        ("TerminateProcess", [h, wintypes.UINT], wintypes.BOOL),
        ("CreateFileW", [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD, wintypes.DWORD, h], h),
        ("GetConsoleScreenBufferInfo", [h, ctypes.POINTER(CONSOLE_SCREEN_BUFFER_INFO)], wintypes.BOOL),
        ("ReadConsoleOutputCharacterW", [h, wintypes.LPWSTR, wintypes.DWORD, COORD, ctypes.POINTER(wintypes.DWORD)], wintypes.BOOL),
        ("WriteConsoleInputW", [h, ctypes.POINTER(INPUT_RECORD), wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)], wintypes.BOOL),
        ("SetConsoleCP", [wintypes.UINT], wintypes.BOOL),
        ("SetConsoleOutputCP", [wintypes.UINT], wintypes.BOOL),
        ("SetConsoleCursorPosition", [h, COORD], wintypes.BOOL),
        ("SetConsoleWindowInfo", [h, wintypes.BOOL, ctypes.POINTER(SMALL_RECT)], wintypes.BOOL),
        ("SetConsoleScreenBufferSize", [h, COORD], wintypes.BOOL),
        ("GetLargestConsoleWindowSize", [h], COORD),
    ]:
        fn = getattr(kernel32, name)
        fn.argtypes = args
        fn.restype = restype
    user32.MapVirtualKeyW.argtypes = [wintypes.UINT, wintypes.UINT]
    user32.MapVirtualKeyW.restype = wintypes.UINT
    user32.VkKeyScanW.argtypes = [wintypes.WCHAR]
    user32.VkKeyScanW.restype = ctypes.c_short


_bind()


class Harness:
    def __init__(self, exe: str, child_args: str, script: Path, out_dir: Path, cwd: str, cols: int, rows: int):
        self.exe = exe
        self.child_args = child_args
        self.script = script
        self.out_dir = out_dir
        self.cwd = cwd
        self.cols = cols
        self.rows = rows
        self.process = None
        self.pid = None
        self.con_in = None
        self.con_out = None
        self.diagnostics: list[str] = []

    def write(self, name: str, content: str) -> None:
        (self.out_dir / name).write_text(content, encoding="utf-8")

    def start(self) -> None:
        self.out_dir.mkdir(parents=True, exist_ok=True)
        si = STARTUPINFOW()
        si.cb = ctypes.sizeof(STARTUPINFOW)
        pi = PROCESS_INFORMATION()
        cmdline = f'"{self.exe}"'
        if self.child_args:
            cmdline += " " + self.child_args
        buf = ctypes.create_unicode_buffer(cmdline)
        ok = kernel32.CreateProcessW(
            self.exe,
            buf,
            None,
            None,
            False,
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
            None,
            self.cwd,
            ctypes.byref(si),
            ctypes.byref(pi),
        )
        if not ok:
            raise OSError(f"CreateProcessW failed: {ctypes.get_last_error()}")
        self.process = pi.hProcess
        self.pid = pi.dwProcessId
        kernel32.CloseHandle(pi.hThread)
        self.diagnostics.append(f"pid={self.pid} cols={self.cols} rows={self.rows}")

        attached = False
        for _ in range(100):
            kernel32.FreeConsole()
            if kernel32.AttachConsole(self.pid):
                attached = True
                break
            time.sleep(0.05)
        if not attached:
            raise OSError(f"AttachConsole failed: {ctypes.get_last_error()}")
        self.con_in = kernel32.CreateFileW(
            "CONIN$", GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, 0, None
        )
        self.con_out = kernel32.CreateFileW(
            "CONOUT$", GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, 0, None
        )
        if self.con_in in (None, INVALID_HANDLE_VALUE) or self.con_out in (None, INVALID_HANDLE_VALUE):
            raise OSError(f"open console devices failed: {ctypes.get_last_error()}")
        kernel32.SetConsoleCP(65001)
        kernel32.SetConsoleOutputCP(65001)
        # The console window is created with its default 120x30 size; resize
        # only sticks once the child has finished initializing its console.
        time.sleep(0.4)
        self.resize(self.cols, self.rows)
        self.write("startup-diag.txt", "\n".join(self.diagnostics) + "\n")

    def resize(self, cols: int, rows: int) -> None:
        cols = max(20, cols)
        rows = max(10, rows)
        kernel32.SetConsoleCursorPosition(self.con_out, COORD(0, 0))
        info = CONSOLE_SCREEN_BUFFER_INFO()
        kernel32.GetConsoleScreenBufferInfo(self.con_out, ctypes.byref(info))
        rect = SMALL_RECT(0, 0, cols - 1, rows - 1)
        if cols < info.dwSize.X or rows < info.dwSize.Y:
            r1 = kernel32.SetConsoleWindowInfo(self.con_out, True, ctypes.byref(rect))
            e1 = ctypes.get_last_error()
            r2 = kernel32.SetConsoleScreenBufferSize(self.con_out, COORD(cols, rows))
            e2 = ctypes.get_last_error()
        else:
            r1 = kernel32.SetConsoleScreenBufferSize(self.con_out, COORD(cols, rows))
            e1 = ctypes.get_last_error()
            r2 = kernel32.SetConsoleWindowInfo(self.con_out, True, ctypes.byref(rect))
            e2 = ctypes.get_last_error()
        info2 = CONSOLE_SCREEN_BUFFER_INFO()
        kernel32.GetConsoleScreenBufferInfo(self.con_out, ctypes.byref(info2))
        self.diagnostics.append(
            f"resize {cols}x{rows}: r1={int(bool(r1))}/{e1} r2={int(bool(r2))}/{e2} "
            f"now buffer={info2.dwSize.X}x{info2.dwSize.Y} "
            f"window={info2.srWindow.Left},{info2.srWindow.Top}-{info2.srWindow.Right},{info2.srWindow.Bottom}"
        )
        self.cols = cols
        self.rows = rows

    def rows_text(self) -> tuple[list[str], CONSOLE_SCREEN_BUFFER_INFO]:
        info = CONSOLE_SCREEN_BUFFER_INFO()
        if not kernel32.GetConsoleScreenBufferInfo(self.con_out, ctypes.byref(info)):
            raise OSError("GetConsoleScreenBufferInfo failed")
        width, height = info.dwSize.X, info.dwSize.Y
        rows: list[str] = []
        buf = ctypes.create_unicode_buffer(width + 1)
        got = wintypes.DWORD(0)
        for y in range(height):
            kernel32.ReadConsoleOutputCharacterW(self.con_out, buf, width, COORD(0, y), ctypes.byref(got))
            rows.append(buf.value)
        return rows, info

    def screen_text(self) -> str:
        rows, _ = self.rows_text()
        return "\n".join(row.rstrip() for row in rows)

    def snapshot(self) -> str:
        rows, info = self.rows_text()
        header = (
            f"size={info.dwSize.X}x{info.dwSize.Y} "
            f"cursor={info.dwCursorPosition.X},{info.dwCursorPosition.Y} "
            f"window={info.srWindow.Left},{info.srWindow.Top}-{info.srWindow.Right},{info.srWindow.Bottom}"
        )
        body = "\n".join(f"{index + 1:3d}| {row}" for index, row in enumerate(rows))
        return header + "\n" + body

    def key_event(self, vk: int, ch: str, control: int) -> None:
        scan = user32.MapVirtualKeyW(vk, 0) if vk else 0
        records = (INPUT_RECORD * 2)()
        for index, down in enumerate((1, 0)):
            records[index].EventType = KEY_EVENT
            records[index].Event.KeyEvent.bKeyDown = down
            records[index].Event.KeyEvent.wRepeatCount = 1
            records[index].Event.KeyEvent.wVirtualKeyCode = vk
            records[index].Event.KeyEvent.wVirtualScanCode = scan
            records[index].Event.KeyEvent.UnicodeChar = ch
            records[index].Event.KeyEvent.dwControlKeyState = control
        written = wintypes.DWORD(0)
        if not kernel32.WriteConsoleInputW(self.con_in, records, 2, ctypes.byref(written)):
            raise OSError(f"WriteConsoleInputW failed: {ctypes.get_last_error()}")
        time.sleep(0.012)

    def send_text(self, text: str) -> None:
        for ch in text:
            if ch in "\r\n":
                self.key_event(VK_RETURN, "\r", 0)
                continue
            scan = user32.VkKeyScanW(ch)
            vk = 0
            control = 0
            if scan != -1:
                vk = scan & 0xFF
                state = (scan >> 8) & 0xFF
                if state & 1:
                    control |= SHIFT_PRESSED
                if state & 2:
                    control |= LEFT_CTRL_PRESSED
            self.key_event(vk, ch, control)

    def send_key(self, name: str) -> None:
        simple = {
            "enter": (VK_RETURN, "\r", 0),
            "esc": (VK_ESCAPE, "\x1b", 0),
            "tab": (VK_TAB, "\t", 0),
            "backspace": (VK_BACK, "\b", 0),
            "up": (0x26, "\x00", 0),
            "down": (0x28, "\x00", 0),
            "left": (0x25, "\x00", 0),
            "right": (0x27, "\x00", 0),
            "home": (0x24, "\x00", 0),
            "end": (0x23, "\x00", 0),
            "delete": (0x2E, "\x00", 0),
            "ctrl-c": (0x43, "\x03", LEFT_CTRL_PRESSED),
            "ctrl-v": (0x56, "\x16", LEFT_CTRL_PRESSED),
            "ctrl-j": (0x4A, "\n", LEFT_CTRL_PRESSED),
            "ctrl-z": (0x5A, "\x1a", LEFT_CTRL_PRESSED),
            "ctrl-r": (0x52, "\x12", LEFT_CTRL_PRESSED),
            "ctrl-u": (0x55, "\x15", LEFT_CTRL_PRESSED),
            "ctrl-d": (0x44, "\x04", LEFT_CTRL_PRESSED),
        }
        if name not in simple:
            raise ValueError(f"unknown key: {name}")
        vk, ch, control = simple[name]
        self.key_event(vk, ch, control)

    def wait_for(self, pattern: str, timeout_ms: int, line_no: int, present: bool = True) -> None:
        regex = re.compile(pattern)
        deadline = time.monotonic() + timeout_ms / 1000.0
        while time.monotonic() < deadline:
            if bool(regex.search(self.screen_text())) == present:
                return
            time.sleep(0.1)
        wording = "waitfor" if present else "waitfornot"
        raise RuntimeError(f"{wording} timed out for /{pattern}/ at script line {line_no}")

    def run_script(self) -> None:
        for line_no, raw in enumerate(self.script.read_text(encoding="utf-8").splitlines(), start=1):
            line = raw.rstrip()
            if not line or line.startswith("#"):
                continue
            head, _, rest = line.partition(" ")
            try:
                if head == "sleep":
                    time.sleep(int(rest) / 1000.0)
                elif head == "send":
                    self.send_text(rest)
                elif head == "key":
                    self.send_key(rest.strip())
                elif head == "resize":
                    cols, rows = rest.split()
                    self.resize(int(cols), int(rows))
                elif head in ("waitfor", "waitfornot"):
                    pattern, timeout = rest.split(" ", 1)
                    self.wait_for(pattern, int(timeout), line_no, present=head == "waitfor")
                elif head == "snap":
                    self.write(f"snap-{rest.strip()}.txt", self.snapshot())
                elif head == "note":
                    with (self.out_dir / "notes.log").open("a", encoding="utf-8") as handle:
                        handle.write(f"{time.time()} {rest}\n")
                else:
                    raise RuntimeError(f"unknown script command: {head}")
            except Exception as error:
                with (self.out_dir / "harness-errors.log").open("a", encoding="utf-8") as handle:
                    handle.write(f"line {line_no}: {line}\n{error}\n")
                raise

    def finish(self) -> int:
        waited = kernel32.WaitForSingleObject(self.process, 15000)
        if waited == WAIT_TIMEOUT:
            kernel32.TerminateProcess(self.process, 124)
            kernel32.WaitForSingleObject(self.process, 5000)
        code = wintypes.DWORD(0)
        kernel32.GetExitCodeProcess(self.process, ctypes.byref(code))
        signed = code.value - 0x100000000 if code.value >= 0x80000000 else code.value
        self.write("final-screen.txt", self.snapshot())
        self.write("exit-code.txt", str(signed))
        kernel32.FreeConsole()
        kernel32.CloseHandle(self.process)
        return signed


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", required=True)
    parser.add_argument("--args", default="")
    parser.add_argument("--script", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--cwd", default=".")
    parser.add_argument("--cols", type=int, default=120)
    parser.add_argument("--rows", type=int, default=30)
    args = parser.parse_args(argv)
    out_dir = Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)
    try:
        harness = Harness(args.exe, args.args, Path(args.script), out_dir, args.cwd, args.cols, args.rows)
        harness.start()
        harness.run_script()
        harness.finish()
        return 0
    except Exception as error:
        with (out_dir / "harness-errors.log").open("a", encoding="utf-8") as handle:
            handle.write(f"{type(error).__name__}: {error}\n")
        print(f"console harness error: {error}", file=sys.stderr)
        return 99


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
