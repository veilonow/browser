"""Inspect apps that pin certificates or detect root (Traffic beta).

Runs frida-server on the emulator and injects a universal pinning/root-detection bypass into
the one app the user chose, so that app accepts the inspector's certificate and keeps running.
Its traffic then flows through the same CA + iptables + MITM pipeline as everything else.

The PC-side frida package and the on-device frida-server are pinned to the same version.
"""
from __future__ import annotations

import lzma
import subprocess
import time
import urllib.request
from pathlib import Path
from typing import Callable, Optional

from android_manager.avd_service import AvdService

FRIDA_VERSION = "17.25.0"
FRIDA_SERVER_SHA256 = "6ee3d9c23149d23df0fda27663dbb6ef9ad1aa2f6166dc5e6dbcab455bd83719"
FRIDA_SERVER_URL = (
    f"https://github.com/frida/frida/releases/download/{FRIDA_VERSION}/"
    f"frida-server-{FRIDA_VERSION}-android-x86_64.xz"
)
REMOTE_FRIDA = "/data/local/tmp/frida-server"


def _default_download(url: str) -> bytes:
    with urllib.request.urlopen(url, timeout=300) as resp:  # noqa: S310 - pinned GitHub release URL
        return resp.read()


def _pretty(package: str) -> str:
    """A readable name from a package id: com.supercell.clashofclans -> Clashofclans."""
    last = package.split(".")[-1].replace("_", " ").strip()
    return last[:1].upper() + last[1:] if last else package


class FridaService:
    def __init__(
        self,
        avd: AvdService,
        frida_module: object | None = None,
        downloader: Callable[[str], bytes] = _default_download,
        scripts_dir: Path | None = None,
    ) -> None:
        self.avd = avd
        self._frida = frida_module
        self._download = downloader
        self.scripts_dir = scripts_dir or (Path(__file__).resolve().parent / "scripts")
        # One hooked app per phone; (device, session, script, pid) kept alive here.
        self._active: dict[int, dict[str, object]] = {}

    # ---- frida python (lazy so the module imports without it, and tests can inject) ----
    @property
    def frida(self) -> object:
        if self._frida is None:
            import frida  # noqa: PLC0415 - optional heavy dependency, imported on demand

            self._frida = frida
        return self._frida

    # ---- adb helpers ----
    def _adb(self, console_port: int, *args: str, check: bool = True, timeout: int = 90) -> str:
        result = self.avd.runner(
            [self.avd._tool("adb"), "-s", self.avd.serial(console_port), *args],
            check=check, capture_output=True, text=True, timeout=timeout,
        )
        return str(getattr(result, "stdout", "") or "")

    def _ensure_root(self, console_port: int) -> None:
        self._adb(console_port, "root", check=False)
        self._adb(console_port, "wait-for-device", check=False)
        if self._adb(console_port, "shell", "id", "-u", check=False).strip() != "0":
            raise RuntimeError(
                "This phone's Android image doesn't allow root, which inspecting pinned apps needs. "
                "Use a phone made with a Google APIs image."
            )

    def _server_running(self, console_port: int) -> bool:
        return bool(self._adb(console_port, "shell", "pidof", "frida-server", check=False).strip())

    # ---- frida-server lifecycle ----
    def _local_server(self, progress: Optional[Callable[[str], None]] = None) -> Path:
        """Path to the decompressed frida-server binary, downloading it once."""
        out = Path(self.avd.data_dir) / "frida" / f"frida-server-{FRIDA_VERSION}"
        if out.exists():
            return out
        out.parent.mkdir(parents=True, exist_ok=True)
        if progress:
            progress("Downloading frida-server (first use, ~45 MB)")
        blob = self._download(FRIDA_SERVER_URL)
        import hashlib

        got = hashlib.sha256(blob).hexdigest()
        if got != FRIDA_SERVER_SHA256:
            raise RuntimeError(f"frida-server failed verification (sha256 {got})")
        if progress:
            progress("Unpacking frida-server")
        binary = lzma.decompress(blob)
        tmp = out.with_suffix(".part")
        tmp.write_bytes(binary)
        tmp.replace(out)
        return out

    def ensure_server(self, console_port: int, progress: Optional[Callable[[str], None]] = None) -> None:
        self.avd.require_ready(console_port)
        self._ensure_root(console_port)
        if self._server_running(console_port):
            return
        local = self._local_server(progress)
        if progress:
            progress("Starting frida-server on the phone")
        self._adb(console_port, "push", str(local), REMOTE_FRIDA)
        self._adb(console_port, "shell", "chmod", "755", REMOTE_FRIDA)
        # Detached, as root; survives this adb command returning.
        self._adb(console_port, "shell",
                  f"nohup {REMOTE_FRIDA} >/dev/null 2>&1 &", check=False)
        for _ in range(50):
            if self._server_running(console_port):
                return
            time.sleep(0.2)
        raise RuntimeError("frida-server did not start on the phone.")

    # ---- app listing ----
    def list_apps(self, console_port: int) -> list[dict[str, str]]:
        self.avd.require_ready(console_port)
        out = self._adb(console_port, "shell", "pm", "list", "packages", "-3")
        pkgs = sorted(line[len("package:"):].strip() for line in out.splitlines() if line.startswith("package:"))
        return [{"package": p, "name": _pretty(p)} for p in pkgs]

    # ---- hook a chosen app ----
    def _unpin_js(self) -> str:
        return (self.scripts_dir / "unpin.js").read_text(encoding="utf-8")

    def launch(self, console_port: int, package: str, progress: Optional[Callable[[str], None]] = None) -> dict[str, object]:
        if not package or "/" in package or " " in package:
            raise ValueError("bad package name")
        self.ensure_server(console_port, progress)
        self.stop(console_port)  # one hooked app per phone

        device = self.frida.get_device(self.avd.serial(console_port), timeout=10)
        messages: list[str] = []

        def on_message(message: dict, data: object) -> None:
            if message.get("type") == "send":
                payload = message.get("payload") or {}
                if isinstance(payload, dict) and payload.get("msg"):
                    messages.append(str(payload["msg"]))
            elif message.get("type") == "error":
                messages.append("script error: " + str(message.get("description", "")))

        try:
            pid = device.spawn([package])
            session = device.attach(pid)
            script = session.create_script(self._unpin_js())
            script.on("message", on_message)
            script.load()
            device.resume(pid)
        except Exception as e:  # noqa: BLE001 - surfaced to the user verbatim
            raise RuntimeError(f"Couldn't start {package} with the bypass: {e}") from e

        self._active[console_port] = {"device": device, "session": session, "script": script, "pid": pid, "package": package}
        time.sleep(1.5)  # let the first hooks fire so the user sees confirmation
        return {"ok": True, "package": package, "pid": pid, "hooks": messages}

    def active(self, console_port: int) -> Optional[str]:
        a = self._active.get(console_port)
        return str(a["package"]) if a else None

    def stop(self, console_port: int) -> dict[str, object]:
        a = self._active.pop(console_port, None)
        if not a:
            return {"ok": True, "stopped": None}
        for step in (
            lambda: a["script"].unload(),  # type: ignore[attr-defined]
            lambda: a["session"].detach(),  # type: ignore[attr-defined]
        ):
            try:
                step()
            except Exception:  # noqa: BLE001 - the app may already be gone
                pass
        return {"ok": True, "stopped": a.get("package")}

    def shutdown_server(self, console_port: int) -> None:
        """Stop frida-server entirely (used when inspection stops)."""
        for port in list(self._active):
            self.stop(port)
        self._adb(console_port, "shell", "pkill", "-f", "frida-server", check=False)
