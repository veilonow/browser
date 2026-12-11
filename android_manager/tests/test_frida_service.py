import lzma

import pytest

from android_manager import frida_service
from android_manager.avd_service import AvdService
from android_manager.frida_service import FridaService


class FakeAdb:
    """Minimal adb for the manager's shell calls; frida-server appears after it is started."""

    def __init__(self, uid="0", packages=("com.bank.app", "com.shop")):
        self.calls = []
        self.uid = uid
        self.packages = packages
        self.server_started = False

    def __call__(self, args, **kwargs):
        self.calls.append(args)
        tail = args[3:] if args[:2] == ["adb", "-s"] else args[1:]

        class R:
            stdout = ""
        r = R()
        if args[:2] == ["adb", "-s"] and args[3:4] == ["shell"]:
            sub = args[4:]
            if sub[:1] == ["id"]:
                r.stdout = self.uid + "\n"
            elif sub[:1] == ["pidof"]:
                r.stdout = "900\n" if self.server_started else "\n"
            elif sub[:1] == ["getprop"]:
                r.stdout = "1\n"
            elif sub[:3] == ["pm", "list", "packages"]:
                r.stdout = "".join(f"package:{p}\n" for p in self.packages)
            elif sub and sub[0].startswith("nohup"):
                self.server_started = True
        elif tail[:1] == ["devices"] or args[-1:] == ["devices"]:
            r.stdout = "List of devices attached\nemulator-5556\tdevice\n"
        return r


class FakeScript:
    def __init__(self, source, hooks):
        self.source = source
        self._hooks = hooks
        self._cb = None
        self.loaded = False
        self.unloaded = False

    def on(self, event, cb):
        self._cb = cb

    def load(self):
        self.loaded = True
        for h in self._hooks:
            self._cb({"type": "send", "payload": {"type": "unpin", "msg": h}}, None)

    def unload(self):
        self.unloaded = True


class FakeSession:
    def __init__(self, hooks):
        self._hooks = hooks
        self.detached = False
        self.script = None

    def create_script(self, source):
        self.script = FakeScript(source, self._hooks)
        return self.script

    def detach(self):
        self.detached = True


class FakeDevice:
    def __init__(self, hooks):
        self._hooks = hooks
        self.events = []
        self.sessions = []

    def spawn(self, argv):
        self.events.append(("spawn", argv[0]))
        return 1234

    def attach(self, pid):
        self.events.append(("attach", pid))
        s = FakeSession(self._hooks)
        self.sessions.append(s)
        return s

    def resume(self, pid):
        self.events.append(("resume", pid))


class FakeFrida:
    def __init__(self, hooks):
        self.device = FakeDevice(hooks)

    def get_device(self, serial, timeout=10):
        self.device.serial = serial
        return self.device


def make(tmp_path, adb, frida_mod=None, downloader=None):
    avd = AvdService(data_dir=str(tmp_path), runner=adb, which=lambda n: n)
    return FridaService(avd, frida_module=frida_mod, downloader=downloader or (lambda u: b""))


def test_list_apps_parses_user_packages(tmp_path):
    svc = make(tmp_path, FakeAdb(packages=("com.bank.app", "com.a")))
    apps = svc.list_apps(5556)
    assert apps == [{"package": "com.a", "name": "A"}, {"package": "com.bank.app", "name": "App"}]


def test_ensure_server_downloads_verifies_decompresses_pushes_and_starts(tmp_path, monkeypatch):
    binary = b"\x7fELF fake frida-server"
    blob = lzma.compress(binary)
    import hashlib
    monkeypatch.setattr(frida_service, "FRIDA_SERVER_SHA256", hashlib.sha256(blob).hexdigest())
    adb = FakeAdb()
    svc = make(tmp_path, adb, downloader=lambda url: blob)
    svc.ensure_server(5556)
    # Local binary cached and decompressed.
    assert (tmp_path / "frida" / f"frida-server-{frida_service.FRIDA_VERSION}").read_bytes() == binary
    shells = ["".join(c[4:5]) for c in adb.calls if c[3:4] == ["shell"]]
    assert any(c[4:6] == ["chmod", "755"] for c in adb.calls)
    assert any(str(c[4:5]).startswith("['nohup") for c in adb.calls), adb.calls
    assert adb.server_started


def test_ensure_server_rejects_a_tampered_binary(tmp_path):
    svc = make(tmp_path, FakeAdb(), downloader=lambda url: lzma.compress(b"evil"))
    with pytest.raises(RuntimeError, match="verification"):
        svc.ensure_server(5556)


def test_launch_spawns_attaches_injects_and_resumes_then_stop_detaches(tmp_path, monkeypatch):
    monkeypatch.setattr(frida_service.time, "sleep", lambda *_: None)
    adb = FakeAdb()
    adb.server_started = True  # server already up, skip download
    frida_mod = FakeFrida(hooks=["hooked: okhttp3.CertificatePinner.check", "ready: pinning and root checks neutralised"])
    svc = make(tmp_path, adb, frida_mod=frida_mod)
    out = svc.launch(5556, "com.bank.app")
    assert out["ok"] and out["package"] == "com.bank.app" and out["pid"] == 1234
    assert "ready: pinning and root checks neutralised" in out["hooks"]
    assert frida_mod.device.events == [("spawn", "com.bank.app"), ("attach", 1234), ("resume", 1234)]
    assert frida_mod.device.sessions[0].script.loaded
    assert svc.active(5556) == "com.bank.app"
    svc.stop(5556)
    assert frida_mod.device.sessions[0].script.unloaded
    assert frida_mod.device.sessions[0].detached
    assert svc.active(5556) is None


def test_launch_without_root_explains(tmp_path):
    adb = FakeAdb(uid="2000")
    svc = make(tmp_path, adb, frida_mod=FakeFrida(hooks=[]))
    with pytest.raises(RuntimeError, match="Google APIs image"):
        svc.launch(5556, "com.bank.app")


def test_launch_replaces_the_previously_hooked_app(tmp_path, monkeypatch):
    monkeypatch.setattr(frida_service.time, "sleep", lambda *_: None)
    adb = FakeAdb()
    adb.server_started = True
    frida_mod = FakeFrida(hooks=["ready"])
    svc = make(tmp_path, adb, frida_mod=frida_mod)
    svc.launch(5556, "com.bank.app")
    svc.launch(5556, "com.shop")
    assert frida_mod.device.sessions[0].detached, "first app must be released when a second is hooked"
    assert svc.active(5556) == "com.shop"


def test_bad_package_name_refused(tmp_path):
    svc = make(tmp_path, FakeAdb(), frida_mod=FakeFrida(hooks=[]))
    with pytest.raises(ValueError):
        svc.launch(5556, "com.evil/../x")
