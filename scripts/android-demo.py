import pathlib
import re
import subprocess
import sys
import time
import xml.etree.ElementTree as ET

PACKAGE = "dev.supernsh.bluetooth.demo"
WAITING = ("Requesting Bluetooth permission", "Scanning")


def adb(*args, check=True):
    return subprocess.run(["adb", *args], check=check, capture_output=True, text=True, timeout=180).stdout


def nodes():
    adb("shell", "uiautomator", "dump", "/sdcard/ui.xml", check=False)
    try:
        return list(ET.fromstring(adb("shell", "cat", "/sdcard/ui.xml", check=False)).iter("node"))
    except ET.ParseError:
        return []


def fail(message):
    print(adb("logcat", "-d", "-t", "400", check=False))
    sys.exit(message)


def find(description, wanted, seconds):
    deadline = time.monotonic() + seconds
    seen = []
    while time.monotonic() < deadline:
        seen = nodes()
        for node in seen:
            if wanted(node):
                return node
        time.sleep(1)
    shown = [node.get("text") for node in seen if node.get("text")]
    fail(f"never saw {description}; on screen: {shown}")


def tap(node):
    left, top, right, bottom = map(int, re.findall(r"\d+", node.get("bounds")))
    adb("shell", "input", "tap", str((left + right) // 2), str((top + bottom) // 2))


def status():
    shown = [
        node.get("text") or node.get("content-desc", "")
        for node in nodes()
        if node.get("package") == PACKAGE
    ]
    if "Bluetooth demo" not in shown:
        return None
    return next((text for text in shown if text not in ("", "none", "Bluetooth demo")), None)


def main():
    if not adb("get-serialno").startswith("emulator-"):
        sys.exit("this changes device settings, so it only runs on an emulator")
    api = int(adb("shell", "getprop", "ro.build.version.sdk").strip())
    apk = next(pathlib.Path(sys.argv[1]).glob("*.apk"))
    adb("shell", "settings", "put", "secure", "location_mode", "3", check=False)
    adb("shell", "svc", "bluetooth", "enable", check=False)
    adb("install", "-r", str(apk))
    adb("shell", "monkey", "-p", PACKAGE, "-c", "android.intent.category.LAUNCHER", "1")

    allow = "permission_allow_button" if api >= 31 else "permission_allow_foreground_only_button"
    allowed = False
    shown = None
    deadline = time.monotonic() + 240
    while time.monotonic() < deadline:
        button = next(
            (node for node in nodes() if node.get("resource-id", "").split(":id/")[-1] == allow),
            None,
        )
        if button is not None:
            tap(button)
            allowed = True
        else:
            shown = status()
            if shown is not None and shown not in WAITING:
                break
        time.sleep(1)
    print(f"API {api}: allowed the prompt: {allowed}, status: {shown}")
    if shown is None or shown in WAITING:
        fail("the demo never finished")
    if not adb("shell", "pidof", PACKAGE, check=False).strip():
        fail("the demo is not running any more")
    if api >= 31 and not (allowed and shown in ("No devices found", "Connecting", "Connected")):
        fail(f"the permission prompt and the scan did not both run: {shown}")


if __name__ == "__main__":
    main()
