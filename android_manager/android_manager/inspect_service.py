"""All-apps traffic inspection on emulator phones (Traffic beta).

Puts Veilo's CA into the phone's system certificate store and sends the phone's TCP 443/80
to the inspector in the Veilo app. Root comes from `adb root`, which Google APIs system
images allow. Nothing is written to the system image: the certificates sit on a tmpfs and
the iptables rules live in memory, so a reboot undoes both.
"""
from __future__ import annotations

import subprocess
from pathlib import Path

from android_manager.avd_service import AvdService

REMOTE_DIR = "/data/local/tmp"
REMOTE_SCRIPT = f"{REMOTE_DIR}/veilo-inspect.sh"

# Runs on the phone as root. Android 14+ reads CAs from the conscrypt APEX, which every
# app's mount namespace sees separately, so the store is bind-mounted into zygote and apps.
SCRIPT = r"""#!/system/bin/sh
CHAIN=VEILO_INSPECT
TMPD=${VEILO_TMPD:-/data/local/tmp}
SAVED=$TMPD/veilo-proxy-before
STORE=${VEILO_STORE:-/system/etc/security/cacerts}
APEX=${VEILO_APEX:-/apex/com.android.conscrypt/cacerts}
CMDLINE=${VEILO_CMDLINE:-/data/local/tmp/chrome-command-line}

undo_rules() {
  iptables -t nat -D OUTPUT -j $CHAIN 2>/dev/null
  iptables -t nat -F $CHAIN 2>/dev/null
  iptables -t nat -X $CHAIN 2>/dev/null
  for t in iptables ip6tables; do
    $t -D OUTPUT -j ${CHAIN}_Q 2>/dev/null
    $t -F ${CHAIN}_Q 2>/dev/null
    $t -X ${CHAIN}_Q 2>/dev/null
  done
}

install_ca() {
  name="$1"
  if [ ! -f "$STORE/$name" ]; then
    src=$STORE
    [ -d "$APEX" ] && src=$APEX
    tmp=$TMPD/veilo-ca-copy
    rm -rf "$tmp" && mkdir -p "$tmp" || return 1
    chmod 700 "$tmp"
    cp "$src"/* "$tmp"/ 2>/dev/null
    cp "$TMPD/$name" "$tmp"/ || return 1
    mount -t tmpfs tmpfs "$STORE" || { echo "mount tmpfs on $STORE failed"; return 1; }
    cp "$tmp"/* "$STORE"/ || return 1
    chown root:root "$STORE"/*
    chmod 644 "$STORE"/*
    rm -rf "$tmp"
    # Let the SELinux policy set the right label for this path; hard-coding it is what broke
    # trust on Android 14/15. Fall back to the known labels only if restorecon is missing.
    restorecon -RF "$STORE" 2>/dev/null       || chcon u:object_r:system_security_cacerts_file:s0 "$STORE"/* 2>/dev/null       || chcon u:object_r:system_file:s0 "$STORE"/* 2>/dev/null
    [ -f "$STORE/$name" ] || { echo "certificate missing after install"; return 1; }
  fi
  # Android 14+ reads CAs from the conscrypt APEX; overmount the store into init and zygote so
  # every app forked afterwards sees it.
  if [ -d "$APEX" ]; then
    for pid in 1 $(pidof zygote) $(pidof zygote64); do
      nsenter -t "$pid" -m -- mount --bind "$STORE" "$APEX" 2>/dev/null
    done
  fi
  # Chrome reads the store once at startup, so restart it to pick up the new certificate.
  am force-stop com.android.chrome 2>/dev/null
  am force-stop com.chrome.beta 2>/dev/null
  am force-stop org.chromium.chrome 2>/dev/null
}

case "$1" in
  start)
    name="$2"; p443="$3"; p80="$4"
    install_ca "$name" || exit 1
    # Chrome uses its own root store and ignores the system CA we just installed, so on this
    # debuggable emulator point its command line at us. install_ca already force-stopped Chrome,
    # so it re-reads this on next launch.
    echo 'chrome --ignore-certificate-errors' > $CMDLINE
    chmod 644 $CMDLINE
    [ -f $SAVED ] || settings get global http_proxy > $SAVED
    settings put global http_proxy :0
    undo_rules
    iptables -t nat -N $CHAIN || exit 1
    iptables -t nat -A $CHAIN -d 10.0.2.2 -j RETURN
    iptables -t nat -A $CHAIN -o lo -j RETURN
    iptables -t nat -A $CHAIN -p tcp --dport 443 -j DNAT --to-destination 10.0.2.2:$p443 || exit 1
    iptables -t nat -A $CHAIN -p tcp --dport 80 -j DNAT --to-destination 10.0.2.2:$p80 || exit 1
    iptables -t nat -I OUTPUT -j $CHAIN || exit 1
    # QUIC (UDP 443) and IPv6 would slip past; refusing them makes apps fall back to TCP/IPv4.
    for t in iptables ip6tables; do
      $t -N ${CHAIN}_Q 2>/dev/null
      $t -A ${CHAIN}_Q -p udp --dport 443 -j REJECT
      $t -I OUTPUT -j ${CHAIN}_Q
    done
    ip6tables -A ${CHAIN}_Q -p tcp --dport 443 -j REJECT --reject-with tcp-reset
    ip6tables -A ${CHAIN}_Q -p tcp --dport 80 -j REJECT --reject-with tcp-reset
    echo VEILO_OK
    ;;
  stop)
    undo_rules
    # Give Chrome its normal certificate checking back.
    rm -f $CMDLINE
    am force-stop com.android.chrome 2>/dev/null
    if [ -f $SAVED ]; then
      old=$(cat $SAVED)
      if [ -n "$old" ] && [ "$old" != "null" ]; then settings put global http_proxy "$old"; else settings put global http_proxy :0; fi
      rm -f $SAVED
    fi
    echo VEILO_OK
    ;;
  *)
    echo "usage: $0 start <cert-file> <https-port> <http-port> | stop"; exit 2
    ;;
esac
"""


class InspectService:
    def __init__(self, avd: AvdService) -> None:
        self.avd = avd

    def _adb(self, console_port: int, *args: str, check: bool = True) -> str:
        result = self.avd.runner(
            [self.avd._tool("adb"), "-s", self.avd.serial(console_port), *args],
            check=check, capture_output=True, text=True, timeout=90,
        )
        return str(getattr(result, "stdout", "") or "")

    def _ensure_root(self, console_port: int) -> None:
        self._adb(console_port, "root", check=False)
        self._adb(console_port, "wait-for-device", check=False)
        if self._adb(console_port, "shell", "id", "-u", check=False).strip() != "0":
            raise RuntimeError(
                "This phone's Android image doesn't allow root, which inspecting apps needs. "
                "Phones with Google Play images can't do it; use a phone made with a Google APIs image."
            )

    def _push(self, console_port: int, local: Path, remote: str) -> None:
        self._adb(console_port, "push", str(local), remote)

    def start(self, console_port: int, cert_pem: str, cert_name: str, port_https: int, port_http: int) -> dict[str, object]:
        if not cert_name.endswith(".0") or "/" in cert_name or "\\" in cert_name:
            raise ValueError("bad certificate file name")
        self.avd.require_ready(console_port)
        self._ensure_root(console_port)
        work = Path(self.avd.data_dir) / "inspect"
        work.mkdir(parents=True, exist_ok=True)
        cert = work / cert_name
        cert.write_text(cert_pem, encoding="ascii", newline="\n")
        script = work / "veilo-inspect.sh"
        script.write_text(SCRIPT, encoding="utf-8", newline="\n")
        self._push(console_port, cert, f"{REMOTE_DIR}/{cert_name}")
        self._push(console_port, script, REMOTE_SCRIPT)
        try:
            out = self._adb(console_port, "shell", "sh", REMOTE_SCRIPT, "start", cert_name, str(port_https), str(port_http))
        except subprocess.CalledProcessError as err:
            detail = "\n".join(str(p) for p in (err.stdout, err.stderr) if p).strip()
            raise RuntimeError(f"Couldn't set up inspection on the phone: {detail or err}") from err
        if "VEILO_OK" not in out:
            raise RuntimeError(f"Couldn't set up inspection on the phone: {out.strip()[-400:]}")
        sdk = self._adb(console_port, "shell", "getprop", "ro.build.version.sdk", check=False).strip()
        return {"ok": True, "android_sdk": int(sdk) if sdk.isdigit() else None}

    def stop(self, console_port: int) -> dict[str, object]:
        if self.avd.adb_state(console_port) != "device":
            return {"ok": True, "phone_off": True}
        self._ensure_root(console_port)
        self._push(console_port, self._script_file(), REMOTE_SCRIPT)
        self._adb(console_port, "shell", "sh", REMOTE_SCRIPT, "stop", check=False)
        return {"ok": True}

    def _script_file(self) -> Path:
        work = Path(self.avd.data_dir) / "inspect"
        work.mkdir(parents=True, exist_ok=True)
        script = work / "veilo-inspect.sh"
        script.write_text(SCRIPT, encoding="utf-8", newline="\n")
        return script
