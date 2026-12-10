"""One-click install of everything Windows AVD needs, into Veilo's own tools folder.

Layout under the tools folder: jre/ (Temurin 17), sdk/ (Android SDK), scrcpy/.
Every download is checked against a published SHA-256 before it is unpacked.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import subprocess
import tempfile
import threading
import urllib.request
import zipfile
from pathlib import Path
from typing import Callable

ADOPTIUM_JRE17 = "https://api.adoptium.net/v3/assets/latest/17/hotspot?architecture=x64&image_type=jre&os=windows&vendor=eclipse"
# cmdline-tools 12.0; sdkmanager can update itself later. SHA-256 as published in Scoop's android-clt manifest.
CMDLINE_TOOLS_URL = "https://dl.google.com/android/repository/commandlinetools-win-11076708_latest.zip"
CMDLINE_TOOLS_SHA256 = "4d6931209eebb1bfb7c7e8b240a6a3cb3ab24479ea294f3539429574b1eec862"
SCRCPY_LATEST = "https://api.github.com/repos/Genymobile/scrcpy/releases/latest"
LICENCE_URL = "https://developer.android.com/studio/terms"

# (API level, name customers know). Google APIs x86_64 images, which run fast on PCs.
ANDROID_VERSIONS = [(36, "Android 16"), (35, "Android 15"), (34, "Android 14"), (33, "Android 13"),
                    (31, "Android 12"), (30, "Android 11"), (29, "Android 10")]


def image_for(api: int) -> str:
    return f"system-images;android-{api};google_apis;x86_64"


def android_label(image: str) -> str:
    try:
        api = int(image.split(";")[1].removeprefix("android-"))
    except (IndexError, ValueError):
        return image
    return next((label for a, label in ANDROID_VERSIONS if a == api), f"Android API {api}")


def image_installed(image: str) -> bool:
    from android_manager.tool_locator import android_sdk_roots

    parts = image.split(";")
    if len(parts) != 4:
        return False
    rel = Path("system-images") / parts[1] / parts[2] / parts[3]
    return any((r / rel / "system.img").exists() or (r / rel / "package.xml").exists() for r in android_sdk_roots())


Fetch = Callable[[str, Path | None, Callable[[int, int], None] | None], bytes]


def _fetch(url: str, dest: Path | None = None, progress: Callable[[int, int], None] | None = None) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": "veilo-android-manager"})
    with urllib.request.urlopen(req, timeout=60) as resp:
        if dest is None:
            return resp.read()
        total = int(resp.headers.get("Content-Length") or 0)
        done = 0
        with open(dest, "wb") as out:
            while chunk := resp.read(1 << 20):
                out.write(chunk)
                done += len(chunk)
                if progress:
                    progress(done, total)
    return b""


def verify_sha256(path: Path, expected: str) -> None:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    if h.hexdigest().lower() != expected.strip().lower():
        raise RuntimeError(f"{path.name} failed its checksum check; the download was damaged or changed. Try again.")


def extract_zip(archive: Path, target: Path) -> None:
    """Unpacks into target, dropping a single top-level folder if the archive has one."""
    with zipfile.ZipFile(archive) as z:
        names = [n for n in z.namelist() if n and not n.endswith("/")]
        for n in names:
            p = Path(n)
            if p.is_absolute() or ".." in p.parts:
                raise RuntimeError(f"{archive.name} contains an unsafe path: {n}")
        tops = {Path(n).parts[0] for n in names}
        strip = len(tops) == 1 and all(len(Path(n).parts) > 1 for n in names)
        if target.exists():
            shutil.rmtree(target)
        target.mkdir(parents=True)
        for n in names:
            rel = Path(*Path(n).parts[1:]) if strip else Path(n)
            out = target / rel
            out.parent.mkdir(parents=True, exist_ok=True)
            with z.open(n) as src, open(out, "wb") as dst:
                shutil.copyfileobj(src, dst)


_PERCENT = re.compile(r"\]\s*(\d{1,3})%")


def sdkmanager_percent(line: str) -> int | None:
    m = _PERCENT.search(line)
    return int(m.group(1)) if m else None


class SetupService:
    def __init__(self, tools_dir: str | Path, system_image: str = "system-images;android-35;google_apis;x86_64",
                 fetch: Fetch | None = None) -> None:
        self.tools = Path(tools_dir)
        self.system_image = system_image
        self.fetch = fetch or _fetch
        self._lock = threading.Lock()
        self._job: dict[str, object] = {"running": False, "step": "", "percent": 0, "error": None, "done": False}
        self._accel: dict[str, object] | None = None

    @property
    def sdk(self) -> Path:
        return self.tools / "sdk"

    @property
    def jre(self) -> Path:
        return self.tools / "jre"

    def _image_dir(self) -> Path:
        _, api, flavor, abi = self.system_image.split(";")
        return Path("system-images") / api / flavor / abi

    def status(self) -> dict[str, object]:
        from android_manager.tool_locator import android_sdk_roots, find_android_tool, find_java_home

        image = any((r / self._image_dir() / "system.img").exists() or (r / self._image_dir() / "package.xml").exists()
                    for r in android_sdk_roots())
        parts = [
            ("java", "Java runtime (for Google's SDK tools)", find_java_home() is not None),
            ("cmdline_tools", "Android SDK command-line tools", find_android_tool("avdmanager") is not None),
            ("platform_tools", "Android platform tools (adb)", find_android_tool("adb") is not None),
            ("emulator", "Android Emulator", find_android_tool("emulator") is not None),
            ("system_image", f"Android system image ({self.system_image.split(';')[1]})", image),
            ("scrcpy", "scrcpy (phone screen window)", find_android_tool("scrcpy") is not None),
        ]
        with self._lock:
            job = dict(self._job)
        return {
            "ready": all(ok for _, _, ok in parts),
            "parts": [{"id": i, "label": label, "ok": ok} for i, label, ok in parts],
            "job": job,
            "licence_url": LICENCE_URL,
            "accel": self._accel,
            "download_gb": 2.2,
        }

    def use_installed_sdk(self) -> None:
        """Points the emulator at Veilo's SDK when it is installed and no other SDK is configured."""
        if (self.sdk / "emulator").exists() and not os.getenv("ANDROID_SDK_ROOT"):
            os.environ["ANDROID_SDK_ROOT"] = str(self.sdk)

    def _set(self, **kw: object) -> None:
        with self._lock:
            self._job.update(kw)

    def start(self, accept_licence: bool) -> None:
        if not accept_licence:
            raise RuntimeError("Accept the Android SDK licence to continue.")
        with self._lock:
            if self._job.get("running"):
                return
            self._job = {"running": True, "step": "Starting", "percent": 0, "error": None, "done": False}
        threading.Thread(target=self._run, daemon=True).start()

    def _run(self) -> None:
        try:
            self.tools.mkdir(parents=True, exist_ok=True)
            os.environ["VEILO_ANDROID_HOME"] = str(self.tools)
            st = {p["id"]: p["ok"] for p in self.status()["parts"]}  # type: ignore[index]
            if not st["java"]:
                self._install_java()
            if not st["cmdline_tools"]:
                self._install_cmdline_tools()
            if not (st["platform_tools"] and st["emulator"] and st["system_image"]):
                self._sdk_packages()
            if not st["scrcpy"]:
                self._install_scrcpy()
            self.use_installed_sdk()
            self._set(running=False, done=True, step="Android is ready", percent=100)
            self._accel = None
        except Exception as e:  # reported to the app, which shows it to the customer
            self._set(running=False, error=str(e))

    def _download(self, label: str, url: str, sha256: str, lo: int, hi: int) -> Path:
        tmp = Path(tempfile.mkdtemp(prefix="veilo-android-")) / url.rsplit("/", 1)[-1].split("?")[0]

        def prog(done: int, total: int) -> None:
            if total:
                self._set(percent=lo + (hi - lo) * done // total)

        self._set(step=f"Downloading {label}", percent=lo)
        self.fetch(url, tmp, prog)
        verify_sha256(tmp, sha256)
        return tmp

    def _install_java(self) -> None:
        info = json.loads(self.fetch(ADOPTIUM_JRE17, None, None))
        pkg = info[0]["binary"]["package"]
        z = self._download("Java runtime", pkg["link"], pkg["checksum"], 0, 10)
        self._set(step="Unpacking Java runtime")
        extract_zip(z, self.jre)

    def _install_cmdline_tools(self) -> None:
        z = self._download("Android SDK tools", CMDLINE_TOOLS_URL, CMDLINE_TOOLS_SHA256, 10, 15)
        self._set(step="Unpacking Android SDK tools")
        extract_zip(z, self.sdk / "cmdline-tools" / "latest")

    def _sdk_env(self) -> dict[str, str]:
        from android_manager.tool_locator import find_java_home

        env = dict(os.environ)
        java = find_java_home()
        if java:
            env["JAVA_HOME"] = java
            env["PATH"] = str(Path(java) / "bin") + os.pathsep + env.get("PATH", "")
        env["ANDROID_SDK_ROOT"] = str(self.sdk)
        return env

    def _sdkmanager(self) -> str:
        bat = self.sdk / "cmdline-tools" / "latest" / "bin" / ("sdkmanager.bat" if os.name == "nt" else "sdkmanager")
        if bat.exists():
            return str(bat)
        from android_manager.tool_locator import find_android_tool

        found = find_android_tool("sdkmanager")
        if not found:
            raise RuntimeError("sdkmanager was not found after installing the Android SDK tools.")
        return found

    def images(self) -> dict[str, object]:
        with self._lock:
            job = dict(self._job)
        return {
            "images": [{"api": api, "label": label, "image": image_for(api), "installed": image_installed(image_for(api))}
                       for api, label in ANDROID_VERSIONS],
            "job": job,
        }

    def start_image(self, api: int) -> None:
        """Downloads one more Android version (about 1.5 GB) in the background."""
        if api not in {a for a, _ in ANDROID_VERSIONS}:
            raise RuntimeError("Unknown Android version.")
        if not self.status()["ready"]:
            raise RuntimeError("Set up Android first.")
        with self._lock:
            if self._job.get("running"):
                raise RuntimeError("Another download is still running. Wait for it to finish.")
            self._job = {"running": True, "step": f"Downloading {android_label(image_for(api))}", "percent": 0, "error": None, "done": False}

        def run() -> None:
            try:
                self._sdk_packages([image_for(api)], f"Downloading {android_label(image_for(api))} (about 1.5 GB)")
                self._set(running=False, done=True, step=f"{android_label(image_for(api))} is ready", percent=100)
            except Exception as e:  # shown to the customer
                self._set(running=False, error=str(e))

        threading.Thread(target=run, daemon=True).start()

    def _sdk_packages(self, packages: list[str] | None = None, label: str | None = None) -> None:
        sm = self._sdkmanager()
        self._set(step="Accepting the Android SDK licence", percent=15)
        subprocess.run([sm, f"--sdk_root={self.sdk}", "--licenses"], input="y\n" * 20, text=True,
                       capture_output=True, env=self._sdk_env(), check=False, **_hidden())
        self._set(step=label or "Downloading Android Emulator and the Android system image (about 2 GB)", percent=16)
        packages = packages or ["platform-tools", "emulator", self.system_image]
        proc = subprocess.Popen([sm, f"--sdk_root={self.sdk}", *packages],
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, stdin=subprocess.PIPE, text=True,
                                env=self._sdk_env(), **_hidden())
        assert proc.stdout is not None
        tail: list[str] = []
        buf = ""
        while ch := proc.stdout.read(1):
            if ch in "\r\n":
                if buf.strip():
                    tail = (tail + [buf.strip()])[-5:]
                    pct = sdkmanager_percent(buf)
                    if pct is not None:
                        self._set(percent=16 + pct * 79 // 100)
                buf = ""
            else:
                buf += ch
        if proc.wait() != 0:
            raise RuntimeError("Google's SDK manager failed: " + " | ".join(tail))

    def _install_scrcpy(self) -> None:
        rel = json.loads(self.fetch(SCRCPY_LATEST, None, None))
        assets = {a["name"]: a["browser_download_url"] for a in rel.get("assets", [])}
        name = next((n for n in assets if n.startswith("scrcpy-win64-") and n.endswith(".zip")), None)
        if not name or "SHA256SUMS.txt" not in assets:
            raise RuntimeError("Could not find the scrcpy download for Windows.")
        sums = self.fetch(assets["SHA256SUMS.txt"], None, None).decode()
        sha = next((ln.split()[0] for ln in sums.splitlines() if ln.strip().endswith(name)), None)
        if not sha:
            raise RuntimeError("scrcpy's checksum list does not include its Windows download.")
        z = self._download("scrcpy", assets[name], sha, 95, 99)
        extract_zip(z, self.tools / "scrcpy")

    def check_acceleration(self) -> dict[str, object]:
        """Runs `emulator -accel-check`; without it the emulator is far too slow to use."""
        from android_manager.tool_locator import find_android_tool

        emu = find_android_tool("emulator")
        if not emu:
            self._accel = {"ok": False, "detail": "Install Android first."}
            return self._accel
        r = subprocess.run([emu, "-accel-check"], capture_output=True, text=True, env=self._sdk_env(), check=False, **_hidden())
        out = (r.stdout + r.stderr).strip()
        self._accel = {"ok": r.returncode == 0, "detail": out.splitlines()[-1] if out else ""}
        return self._accel

    def enable_hypervisor(self) -> None:
        """Asks Windows (with a UAC prompt) to turn on Windows Hypervisor Platform; needs a restart."""
        if os.name != "nt":
            raise RuntimeError("Only on Windows.")
        cmd = ("Start-Process dism.exe -Verb RunAs -ArgumentList "
               "'/online','/enable-feature','/featurename:HypervisorPlatform','/all','/norestart'")
        subprocess.run(["powershell", "-NoProfile", "-Command", cmd], check=False, **_hidden())


def _hidden() -> dict[str, object]:
    return {"creationflags": 0x08000000} if os.name == "nt" else {}
