"""Native Linux desktop smoke test. Run inside dbus-run-session + xvfb-run.

Screenshots contain only data generated on the disposable CI machine.
"""
import json
import os
from pathlib import Path
import re
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1]
OUT = Path(os.environ.get("STUTTER_WATCH_TEST_OUTPUT", ROOT / "target/linux-evidence")).resolve()
EXE = Path(os.environ.get("STUTTER_WATCH_TEST_EXECUTABLE", ROOT / "target/release/stutter-watch")).resolve()

def run(*args, **kw):
    return subprocess.run([str(x) for x in args], check=True, **kw)

def wait_for_window(gui, timeout=45):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = subprocess.run(["xdotool", "search", "--name", "^Stutter Watch$"], capture_output=True, text=True)
        if result.returncode == 0 and result.stdout.strip():
            return result.stdout.strip().splitlines()[-1]
        if gui.poll() is not None:
            raise RuntimeError("Linux GUI exited before showing a window")
        time.sleep(.5)
    raise RuntimeError("No Linux app window appeared before timeout")

def wait_for_window_mapped(gui, window, expected, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if gui.poll() is not None:
            raise RuntimeError("Linux GUI exited while changing panel visibility")
        existing = subprocess.run(["xdotool", "search", "--name", "^Stutter Watch$"],
                                  capture_output=True, text=True)
        if existing.returncode != 0 or window not in existing.stdout.split():
            raise RuntimeError("Linux app window disappeared instead of changing visibility")
        result = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", "^Stutter Watch$"],
                                capture_output=True, text=True)
        visible = result.returncode == 0 and window in result.stdout.split()
        if visible == expected:
            return
        time.sleep(.25)
    state = "visible" if expected else "hidden"
    raise RuntimeError(f"Window {window} did not become {state} within {timeout} seconds")

def main():
    OUT.mkdir(parents=True, exist_ok=True)
    config = OUT / "config.toml"
    base = [EXE, "--config", config]
    # Initial config creation is deliberately isolated from XDG user state.
    run(*base, "status", stdout=subprocess.DEVNULL)
    config_text = config.read_text()
    config_text, language_settings = re.subn(r'(?m)^language\s*=\s*"[^"]*"',
                                            'language = "en"', config_text, count=1)
    config_text, flush_settings = re.subn(r"(?m)^flush_seconds\s*=\s*\d+",
                                         "flush_seconds = 10", config_text, count=1)
    if language_settings != 1 or flush_settings != 1:
        raise RuntimeError("Could not set the isolated smoke recorder language and flush interval")
    config.write_text(config_text)
    manager = subprocess.Popen(["openbox"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    gui = subprocess.Popen([str(x) for x in base], stdout=open(OUT / "gui.log", "w"), stderr=subprocess.STDOUT)
    window = None
    try:
        window = wait_for_window(gui, timeout=45)
        activate_deadline = time.monotonic() + 15
        while True:
            act = subprocess.run(["xdotool", "windowactivate", "--sync", window], capture_output=True, text=True)
            if act.returncode == 0:
                break
            if time.monotonic() >= activate_deadline:
                raise RuntimeError(f"Failed to activate Linux app window: {act.stderr.strip()}")
            time.sleep(.5)
        time.sleep(75)
        def click(x, y):
            run("xdotool", "mousemove", "--window", window, x, y, "click", "1")
            time.sleep(1)
        def screenshot(name):
            run("import", "-window", window, OUT / name)
        screenshot("linux-monitor.png")
        click(194, 34)
        screenshot("linux-data.png")
        click(434, 34)
        screenshot("linux-tray.png")
        run(*base, "mark")
        time.sleep(12)
        click(314, 34)
        screenshot("linux-incidents.png")
        # Closing the GUI must keep the independent recorder alive.
        before_close = json.loads(subprocess.check_output([str(x) for x in base] + ["status"], text=True))
        previous_sample = before_close.get("newest_sample_ms")
        if previous_sample is None:
            raise RuntimeError("Recorder has not persisted any samples before closing the GUI")
        run("xdotool", "windowactivate", "--sync", window, "key", "alt+F4")
        wait_for_window_mapped(gui, window, False)
        # A shorter flush interval keeps the test bounded while proving that
        # new samples reach durable storage after the panel is hidden.
        deadline = time.monotonic() + 25
        status = before_close
        while time.monotonic() < deadline:
            time.sleep(2)
            status = json.loads(subprocess.check_output([str(x) for x in base] + ["status"], text=True))
            if status.get("newest_sample_ms", 0) > previous_sample:
                break
        if status.get("newest_sample_ms", 0) <= previous_sample:
            raise RuntimeError("Recorder did not persist new samples while the GUI was hidden")
        (OUT / "status.json").write_text(json.dumps(status, indent=2))
        run(*base, "report", "--hours", "1", stdout=subprocess.DEVNULL)
        csv = OUT / "synthetic-mangohud.csv"
        csv.write_text("fps,frametime,elapsed\n" + "".join(
            f"{1000/(130 if i==80 else 16.6):.3f},{130 if i==80 else 16.6},{i*100000000}\n" for i in range(200)))
        imported = subprocess.check_output([str(x) for x in base] + ["import-mangohud", str(csv)], text=True).strip()
        assert Path(imported).exists()
        # Reopening restores the existing history in the same GUI process.
        run(*base, "show")
        wait_for_window_mapped(gui, window, True)
        time.sleep(1)
        screenshot("linux-history-restored.png")
        click(314, 34)
        screenshot("linux-mangohud.png")
        run("xdotool", "windowactivate", "--sync", window, "key", "alt+F4")
        wait_for_window_mapped(gui, window, False)
        run(*base, "shutdown")
        gui.wait(timeout=15)
        # Verify non-Latin glyphs without depending on machine-installed fonts.
        config_text, language_settings = re.subn(r'(?m)^language\s*=\s*"[^"]*"',
                                                'language = "ja"', config.read_text(), count=1)
        if language_settings != 1:
            raise RuntimeError("Could not set the Japanese smoke-test language")
        config.write_text(config_text)
        gui = subprocess.Popen([str(x) for x in base], stdout=open(OUT / "gui-ja.log", "w"), stderr=subprocess.STDOUT)
        window = wait_for_window(gui, timeout=45)
        time.sleep(1)
        click(194, 34)
        screenshot("linux-japanese.png")
        (OUT / "result.json").write_text(json.dumps({"desktop": "X11 / Xvfb / Mesa", "gui_close_keeps_recording": True,
            "history_reopened": True, "mangohud_import": True, "report": True, "screenshots": sorted(p.name for p in OUT.glob("*.png"))}, indent=2))
    except Exception:
        for log_name in ("gui.log", "gui-restore.log", "gui-ja.log"):
            log_path = OUT / log_name
            if log_path.exists():
                print(f"=== {log_name} ===\n{log_path.read_text(errors='replace')}")
        raise
    finally:
        if gui.poll() is None:
            gui.terminate()
            gui.wait(timeout=10)
        subprocess.run([str(x) for x in base] + ["shutdown"], capture_output=True)
        manager.terminate()

if __name__ == "__main__":
    main()
