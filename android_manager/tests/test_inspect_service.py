import os
import shutil
import stat
import subprocess
from pathlib import Path

import pytest

from android_manager.avd_service import AvdService
from android_manager.inspect_service import SCRIPT, InspectService

STUBS = {
    # Logged and otherwise no-ops: the phone-only commands.
    "iptables": 'echo "iptables $*" >> "$LOG"',
    "ip6tables": 'echo "ip6tables $*" >> "$LOG"',
    "mount": 'echo "mount $*" >> "$LOG"',
    "chown": ":", "chcon": ":", "nsenter": 'echo "nsenter $*" >> "$LOG"',
    "pidof": 'case "$1" in zygote64) echo 700;; esac',
    "ps": "echo 701; echo 702",
    "am": 'echo "am $*" >> "$LOG"',
    "restorecon": 'echo "restorecon $*" >> "$LOG"',
    "settings": 'if [ "$1" = get ]; then cat "$PROXY"; else echo "$4" > "$PROXY"; echo "settings put $3 $4" >> "$LOG"; fi',
}


@pytest.fixture
def phone(tmp_path):
    """A fake phone filesystem plus stubs for Android-only commands."""
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    for name, body in STUBS.items():
        f = bin_dir / name
        f.write_text(f"#!/bin/sh\n{body}\n")
        f.chmod(f.stat().st_mode | stat.S_IEXEC)
    store, apex, tmpd = tmp_path / "store", tmp_path / "apex", tmp_path / "tmpd"
    for d in (store, apex, tmpd):
        d.mkdir()
    (apex / "aaaa1111.0").write_text("google root")
    (tmpd / "c0ffee00.0").write_text("veilo ca")
    script = tmp_path / "veilo-inspect.sh"
    script.write_text(SCRIPT)
    proxy = tmp_path / "proxy"
    proxy.write_text("10.0.2.2:41234\n")
    log = tmp_path / "log"
    log.write_text("")
    # Forward slashes: the Windows CI shell can't glob backslash paths, and phones use them anyway.
    env = dict(os.environ, PATH=f"{bin_dir.as_posix()}{os.pathsep}{os.environ['PATH']}", LOG=log.as_posix(), PROXY=proxy.as_posix(),
               VEILO_STORE=store.as_posix(), VEILO_APEX=apex.as_posix(), VEILO_TMPD=tmpd.as_posix(),
               VEILO_CMDLINE=(tmp_path / "chrome-command-line").as_posix())

    def run(*args):
        return subprocess.run(["sh", script.as_posix(), *args], env=env, capture_output=True, text=True)

    return run, store, log, proxy


def test_start_trusts_the_ca_redirects_traffic_and_stop_restores_the_phones_proxy(phone, tmp_path):
    run, store, log, proxy = phone
    out = run("start", "c0ffee00.0", "40001", "40002")
    assert out.returncode == 0, out.stdout + out.stderr
    assert "VEILO_OK" in out.stdout
    assert sorted(p.name for p in store.iterdir()) == ["aaaa1111.0", "c0ffee00.0"], "system CAs kept, Veilo CA added"
    lines = log.read_text().splitlines()
    assert "iptables -t nat -A VEILO_INSPECT -p tcp --dport 443 -j DNAT --to-destination 10.0.2.2:40001" in lines
    assert "iptables -t nat -A VEILO_INSPECT -p tcp --dport 80 -j DNAT --to-destination 10.0.2.2:40002" in lines
    assert "iptables -t nat -A VEILO_INSPECT -d 10.0.2.2 -j RETURN" in lines, "the inspector itself must not loop"
    assert lines.index("iptables -t nat -A VEILO_INSPECT -d 10.0.2.2 -j RETURN") < lines.index(
        "iptables -t nat -A VEILO_INSPECT -p tcp --dport 443 -j DNAT --to-destination 10.0.2.2:40001")
    assert "iptables -A VEILO_INSPECT_Q -p udp --dport 443 -j REJECT" in lines, "QUIC falls back to TCP"
    # Android 14+: the store is overmounted into init (pid 1) and zygote so new apps see it.
    apex = store.parent.joinpath("apex").as_posix()
    binds = [l for l in lines if l.startswith("nsenter -t ") and l.endswith(f"--bind {store.as_posix()} {apex}")]
    assert len(binds) == 2, binds
    assert any(l.startswith("nsenter -t 1 -m ") for l in binds), "init namespace must be covered"
    assert "am force-stop com.android.chrome" in lines, "Chrome must be restarted to re-read certs"
    assert any(l.startswith("restorecon ") for l in lines), "policy must set the cert label"
    cmdline = tmp_path / "chrome-command-line"
    assert cmdline.read_text().strip() == "chrome --ignore-certificate-errors", "Chrome needs the flag to trust our cert"
    assert proxy.read_text().strip() == ":0", "proxy-aware apps must not bypass the redirect"

    # Starting again (after Detach and a new attach) succeeds without re-copying the cert, and the
    # saved proxy from the first run is still the original, not the :0 we set.
    assert run("start", "c0ffee00.0", "40003", "40004").returncode == 0
    second = run("start", "c0ffee00.0", "40003", "40004")
    assert second.returncode == 0 and "VEILO_OK" in second.stdout
    assert "10.0.2.2:41234" in (proxy.parent / "tmpd" / "veilo-proxy-before").read_text()

    log.write_text("")
    out = run("stop")
    assert out.returncode == 0 and "VEILO_OK" in out.stdout
    assert proxy.read_text().strip() == "10.0.2.2:41234"
    assert "iptables -t nat -D OUTPUT -j VEILO_INSPECT" in log.read_text().splitlines()
    assert not cmdline.exists(), "stopping must restore Chrome's normal certificate checking"


def test_start_fails_loudly_when_the_certificate_cannot_be_mounted(phone, tmp_path):
    run, store, log, proxy = phone
    (tmp_path / "bin" / "mount").write_text("#!/bin/sh\nexit 1\n")
    out = run("start", "c0ffee00.0", "40001", "40002")
    assert out.returncode != 0
    assert "VEILO_OK" not in out.stdout
    assert "DNAT" not in log.read_text(), "no redirect without a trusted CA, or every app would break"


class FakeAdb:
    def __init__(self, uid="0", script_out="VEILO_OK\n"):
        self.calls, self.uid, self.script_out = [], uid, script_out

    def __call__(self, args, **kwargs):
        self.calls.append(args)

        class R:
            stdout = ""
        r = R()
        tail = args[3:]
        if args[:2] == ["adb", "devices"] or args == ["adb", "devices", "-l"]:
            r.stdout = "List of devices attached\nemulator-5556 device\n"
        elif tail == ["shell", "getprop", "sys.boot_completed"]:
            r.stdout = "1\n"
        elif tail == ["shell", "id", "-u"]:
            r.stdout = self.uid + "\n"
        elif tail[:3] == ["shell", "sh", "/data/local/tmp/veilo-inspect.sh"]:
            r.stdout = self.script_out
        elif tail == ["shell", "getprop", "ro.build.version.sdk"]:
            r.stdout = "35\n"
        return r


def test_service_roots_pushes_cert_and_script_then_runs_start(tmp_path):
    adb = FakeAdb()
    svc = InspectService(AvdService(data_dir=str(tmp_path), runner=adb, which=lambda n: n))
    assert svc.start(5556, "-----BEGIN CERTIFICATE-----\nX\n", "c0ffee00.0", 40001, 40002) == {"ok": True, "android_sdk": 35}
    tails = [c[3:] for c in adb.calls if c[:3] == ["adb", "-s", "emulator-5556"]]
    assert ["root"] in tails
    assert ["push", str(tmp_path / "inspect" / "c0ffee00.0"), "/data/local/tmp/c0ffee00.0"] in tails
    assert ["shell", "sh", "/data/local/tmp/veilo-inspect.sh", "start", "c0ffee00.0", "40001", "40002"] in tails
    assert tails.index(["root"]) < tails.index(["shell", "sh", "/data/local/tmp/veilo-inspect.sh", "start", "c0ffee00.0", "40001", "40002"])
    assert (tmp_path / "inspect" / "veilo-inspect.sh").read_bytes().count(b"\r") == 0, "Windows line endings break sh"


def test_service_explains_play_images_cannot_be_rooted(tmp_path):
    svc = InspectService(AvdService(data_dir=str(tmp_path), runner=FakeAdb(uid="2000"), which=lambda n: n))
    with pytest.raises(RuntimeError, match="Google APIs image"):
        svc.start(5556, "pem", "c0ffee00.0", 1, 2)


def test_service_reports_script_failure(tmp_path):
    svc = InspectService(AvdService(data_dir=str(tmp_path), runner=FakeAdb(script_out="mount tmpfs on /system failed\n"), which=lambda n: n))
    with pytest.raises(RuntimeError, match="mount tmpfs"):
        svc.start(5556, "pem", "c0ffee00.0", 1, 2)
