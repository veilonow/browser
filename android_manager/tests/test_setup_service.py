import hashlib
import json
import io
import zipfile
from pathlib import Path

import pytest

from android_manager.setup_service import (
    SetupService,
    extract_zip,
    sdkmanager_percent,
    verify_sha256,
)
from android_manager.tool_locator import find_android_tool, find_java_home


def _zip(files: dict[str, str]) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        for name, body in files.items():
            z.writestr(name, body)
    return buf.getvalue()


def test_verify_sha256_rejects_a_tampered_download(tmp_path):
    f = tmp_path / "x.zip"
    f.write_bytes(b"real")
    verify_sha256(f, hashlib.sha256(b"real").hexdigest())
    with pytest.raises(RuntimeError, match="checksum"):
        verify_sha256(f, hashlib.sha256(b"other").hexdigest())


def test_extract_zip_drops_the_single_top_folder(tmp_path):
    z = tmp_path / "a.zip"
    z.write_bytes(_zip({"jdk-17.0.9+9-jre/bin/java.exe": "", "jdk-17.0.9+9-jre/release": "x"}))
    extract_zip(z, tmp_path / "jre")
    assert (tmp_path / "jre" / "bin" / "java.exe").exists()


def test_extract_zip_refuses_paths_outside_the_target(tmp_path):
    z = tmp_path / "evil.zip"
    z.write_bytes(_zip({"../escape.txt": "x"}))
    with pytest.raises(RuntimeError, match="unsafe"):
        extract_zip(z, tmp_path / "out")
    assert not (tmp_path / "escape.txt").exists()


def test_sdkmanager_percent_reads_progress_lines():
    assert sdkmanager_percent("[=======                                ] 18% Downloading emulator-windows.zip") == 18
    assert sdkmanager_percent("Install Android Emulator v.35.2 in progress") is None


def test_status_lists_missing_parts_until_installed(tmp_path, monkeypatch):
    monkeypatch.setattr("android_manager.tool_locator.shutil.which", lambda name: None)
    for var in ("ANDROID_SDK_ROOT", "ANDROID_HOME", "LOCALAPPDATA", "JAVA_HOME", "ProgramFiles", "ProgramFiles(x86)"):
        monkeypatch.delenv(var, raising=False)
    monkeypatch.setattr(Path, "home", lambda: tmp_path / "home")
    monkeypatch.setenv("VEILO_ANDROID_HOME", str(tmp_path / "tools"))
    svc = SetupService(tmp_path / "tools", system_image="system-images;android-35;google_apis;x86_64")
    st = svc.status()
    assert st["ready"] is False
    assert {p["id"] for p in st["parts"] if not p["ok"]} == {"java", "cmdline_tools", "platform_tools", "emulator", "system_image", "scrcpy"}

    sdk = tmp_path / "tools" / "sdk"
    for rel in ("platform-tools/adb.exe", "emulator/emulator.exe", "cmdline-tools/latest/bin/avdmanager.bat",
                "cmdline-tools/latest/bin/sdkmanager.bat", "system-images/android-35/google_apis/x86_64/system.img"):
        (sdk / rel).parent.mkdir(parents=True, exist_ok=True)
        (sdk / rel).write_text("")
    (tmp_path / "tools" / "jre" / "bin").mkdir(parents=True)
    (tmp_path / "tools" / "jre" / "bin" / "java.exe").write_text("")
    (tmp_path / "tools" / "scrcpy").mkdir(parents=True)
    (tmp_path / "tools" / "scrcpy" / "scrcpy.exe").write_text("")
    st = svc.status()
    assert [p["id"] for p in st["parts"] if not p["ok"]] == []
    assert st["ready"] is True


def test_locator_finds_tools_in_the_veilo_folder(tmp_path, monkeypatch):
    monkeypatch.setattr("android_manager.tool_locator.shutil.which", lambda name: None)
    for var in ("ANDROID_SDK_ROOT", "ANDROID_HOME", "LOCALAPPDATA", "JAVA_HOME", "ProgramFiles", "ProgramFiles(x86)"):
        monkeypatch.delenv(var, raising=False)
    monkeypatch.setattr(Path, "home", lambda: tmp_path / "home")
    tools = tmp_path / "tools"
    monkeypatch.setenv("VEILO_ANDROID_HOME", str(tools))
    (tools / "sdk" / "emulator").mkdir(parents=True)
    (tools / "sdk" / "emulator" / "emulator.exe").write_text("")
    (tools / "scrcpy").mkdir()
    (tools / "scrcpy" / "scrcpy.exe").write_text("")
    (tools / "jre" / "bin").mkdir(parents=True)
    (tools / "jre" / "bin" / "java.exe").write_text("")
    assert find_android_tool("emulator") == str(tools / "sdk" / "emulator" / "emulator.exe")
    assert find_android_tool("scrcpy") == str(tools / "scrcpy" / "scrcpy.exe")
    assert find_java_home() == str(tools / "jre")


def test_install_refuses_without_the_licence(tmp_path):
    svc = SetupService(tmp_path / "tools")
    with pytest.raises(RuntimeError, match="licence"):
        svc.start(accept_licence=False)


def test_java_and_scrcpy_install_from_their_published_checksums(tmp_path):
    jre_zip = _zip({"jdk-17.0.13+11-jre/bin/java.exe": "j"})
    scrcpy_zip = _zip({"scrcpy-win64-v4.1/scrcpy.exe": "s"})
    files = {
        "https://jre.example/jre.zip": jre_zip,
        "https://gh.example/scrcpy-win64-v4.1.zip": scrcpy_zip,
    }
    api = {
        "https://api.adoptium.net": json.dumps([{"binary": {"package": {
            "link": "https://jre.example/jre.zip", "checksum": hashlib.sha256(jre_zip).hexdigest(), "name": "jre.zip"}}}]).encode(),
        "https://api.github.com": json.dumps({"assets": [
            {"name": "scrcpy-win64-v4.1.zip", "browser_download_url": "https://gh.example/scrcpy-win64-v4.1.zip"},
            {"name": "SHA256SUMS.txt", "browser_download_url": "https://gh.example/SHA256SUMS.txt"}]}).encode(),
        "https://gh.example/SHA256SUMS.txt": f"{hashlib.sha256(scrcpy_zip).hexdigest()}  scrcpy-win64-v4.1.zip\n".encode(),
    }

    def fetch(url, dest, progress):
        if dest is None:
            return next(v for k, v in api.items() if url.startswith(k))
        Path(dest).write_bytes(files[url])
        return b""

    svc = SetupService(tmp_path / "tools", fetch=fetch)
    svc._install_java()
    svc._install_scrcpy()
    assert (tmp_path / "tools" / "jre" / "bin" / "java.exe").read_text() == "j"
    assert (tmp_path / "tools" / "scrcpy" / "scrcpy.exe").read_text() == "s"
