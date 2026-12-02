import ctypes as c
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path


class XClientMessage(c.Structure):
    _fields_ = [
        ("type", c.c_int), ("serial", c.c_ulong), ("send_event", c.c_int),
        ("display", c.c_void_p), ("window", c.c_ulong), ("message_type", c.c_ulong),
        ("format", c.c_int), ("data", c.c_long * 5),
    ]


class XEvent(c.Union):
    _fields_ = [("client", XClientMessage), ("pad", c.c_long * 24)]


def close_window(window):
    x11 = c.CDLL("libX11.so.6")
    x11.XOpenDisplay.argtypes = [c.c_char_p]
    x11.XOpenDisplay.restype = c.c_void_p
    x11.XInternAtom.argtypes = [c.c_void_p, c.c_char_p, c.c_int]
    x11.XInternAtom.restype = c.c_ulong
    x11.XSendEvent.argtypes = [c.c_void_p, c.c_ulong, c.c_int, c.c_long, c.POINTER(XEvent)]
    x11.XCloseDisplay.argtypes = [c.c_void_p]
    display = x11.XOpenDisplay(None)
    if not display:
        raise RuntimeError("Could not open the X11 display")
    try:
        event = XEvent()
        event.client.type = 33  # ClientMessage from the X11 protocol.
        event.client.display = display
        event.client.window = window
        event.client.message_type = x11.XInternAtom(display, b"WM_PROTOCOLS", 0)
        event.client.format = 32
        event.client.data[0] = x11.XInternAtom(display, b"WM_DELETE_WINDOW", 0)
        if not x11.XSendEvent(display, window, 0, 0, c.byref(event)):
            raise RuntimeError("Could not send the window manager close event")
    finally:
        x11.XCloseDisplay(display)


def window_info(*options):
    result = subprocess.run(
        ["xwininfo", *options], capture_output=True, text=True,
        env=dict(os.environ, LC_ALL="C"),
    )
    # X11 can remove a transient startup window between listing and reading its attributes.
    return result.stdout if result.returncode == 0 else ""


def wait_for_window(process):
    deadline = time.monotonic() + 45
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"Tarab exited during startup with status {process.returncode}")
        tree = window_info("-root", "-tree")
        for window in re.findall(r'^\s+(0x[\da-f]+) "TARAB":.*\b1200x800\b', tree, re.M):
            details = window_info("-id", window)
            if "Map State: IsViewable" in details:
                return int(window, 16)
        time.sleep(0.5)
    raise RuntimeError("Tarab did not show its main window")


def smoke_package(executable):
    with tempfile.TemporaryDirectory(prefix="tarab-package-smoke-") as root:
        profile = Path(root)
        env = dict(os.environ, APPIMAGE_EXTRACT_AND_RUN="1", LC_ALL="C", MESA_SHADER_CACHE_DISABLE="true")
        for directory in ("data", "config", "cache", "state"):
            path = profile / directory
            path.mkdir()
            env[f"XDG_{directory.upper()}_HOME"] = str(path)
        app_data = profile / "data" / "com.fawaz.tarab"
        app_data.mkdir()
        (app_data / "settings.json").write_text(json.dumps({
            "tarab-settings": {"state": {
                "hideToStatusIconOnClose": False,
                "desktopStatusIconEnabled": False,
                "reducedEffects": True,
            }, "version": 7},
        }))
        alsa = profile / "asound.conf"
        alsa.write_text("pcm.!default { type null }\n")
        env["ALSA_CONFIG_PATH"] = str(alsa)
        log = profile / "app.log"
        with log.open("wb") as output:
            process = subprocess.Popen(
                [str(executable)],
                env=env,
                stdout=output,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
            try:
                window = wait_for_window(process)
                # Let the newly shown renderer finish hydrating the session and its quit listener.
                time.sleep(3)
                close_window(window)
                if process.wait(timeout=15) != 0:
                    raise RuntimeError(f"Tarab quit with status {process.returncode}")
                diagnostics = log.read_text(errors="replace")
                if "Timed out waiting for the final playback session save" in diagnostics:
                    raise RuntimeError("Tarab closed before confirming the session save")
                session = json.loads((app_data / "tarab-player.dat").read_text())["player-state"]
                if session["revision"] <= 0:
                    raise RuntimeError("Tarab did not save a fresh player session")
            except Exception:
                print(log.read_text(errors="replace"), file=sys.stderr)
                raise
            finally:
                if process.poll() is None:
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    process.wait()


if __name__ == "__main__":
    package = Path(sys.argv[1]).resolve(strict=True)
    smoke_package(package)
    print(f"Opened {package.name} from a clean profile and saved its session on close.")
