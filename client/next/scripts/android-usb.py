"""Package our NSH activity with a loopback-only exception for USB testing.

NSH 0.11.0 offers a global cleartext flag. Keep that off. Only build this
variant for local trials, sign it with the Android *debug* key and never ship
it through the normal updater or store.
"""
import json
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path
from zipfile import ZipFile, ZIP_DEFLATED

root = Path(__file__).resolve().parents[1]
sdk = Path(os.environ.get("ANDROID_HOME") or os.environ["ANDROID_SDK_ROOT"])
tools = sdk / "build-tools" / "36.0.0"
folder = root / "dist/android"
base = folder / "Looklook Next.apk"
apk = folder / "Looklook Next USB.apk"
run = subprocess.check_call
key = Path(os.environ.get("ANDROID_USER_HOME", Path.home() / ".android")) / "debug.keystore"

def tool(name):
    exe = shutil.which(name, path=str(tools))
    if not exe:
        raise RuntimeError(f"Install Android build-tools 36.0.0 for {name}")
    return exe

# Native compilation can outlive a source edit. Give the USB variant the
# version of the compiled app, even if the checkout has since moved on.
badging = subprocess.check_output([tool("aapt"), "dump", "badging", base], text=True)
package = re.search(r"^package: name='dev\.looklook\.next' versionCode='(\d+)' versionName='([^']+)'", badging, re.M)
if not package:
    raise RuntimeError("Unexpected input APK identity or missing Android version")
code, version = package.groups()

with tempfile.TemporaryDirectory(prefix="next-usb-") as temp:
    work = Path(temp)
    res = work / "res"
    (res / "mipmap-xxxhdpi").mkdir(parents=True)
    (res / "xml").mkdir()
    shutil.copy(root / "android/next_network.xml", res / "xml")
    platform = sdk / "platforms/android-36/android.jar"
    # Keep the runtime dex intact. The minimum API supports multidex directly.
    classes = work / "classes"
    classes.mkdir()
    run(["javac", "--release", "8", "-cp", platform, "-d", classes, root / "android/SessionApplication.java"])
    run([tool("d8"), "--min-api", "26", "--lib", platform, "--output", work, *sorted(classes.rglob("*.class"))])
    with ZipFile(base) as raw:
        icon = raw.read("res/mipmap-xxxhdpi-v4/ic_launcher.png")
        (res / "mipmap-xxxhdpi/ic_launcher.png").write_bytes(icon)
        required = {"classes.dex", "assets/nsh/bundle.nshc", "assets/nsh/app.json", "assets/nsh/capabilities.json"}
        if not required <= set(raw.namelist()) or json.loads(raw.read("assets/nsh/app.json"))["id"] != "dev.looklook.next":
            raise RuntimeError("Missing or invalid Looklook Next assets")
        run([tool("aapt2"), "compile", "--dir", res, "-o", work / "compiled.zip"])
        run([tool("aapt2"), "link", "-o", work / "contents.apk", "-I", platform,
             "--min-sdk-version", "26", "--target-sdk-version", "36", "--version-code", code,
             "--version-name", version, "--manifest", root / "android/AndroidManifest.xml", work / "compiled.zip"])
        with ZipFile(work / "contents.apk", "a", compression=ZIP_DEFLATED) as out:
            out.write(work / "classes.dex", "classes2.dex")
            for name in raw.namelist():
                if name.startswith(("assets/", "lib/")) or name == "classes.dex":
                    out.writestr(name, raw.read(name))
    run([tool("zipalign"), "-P", "16", "4", work / "contents.apk", work / "aligned.apk"])
    if not key.is_file():
        raise RuntimeError("Android debug keystore not found. Build the standard NSH debug APK first.")
    run([tool("apksigner"), "sign", "--ks", key, "--ks-key-alias", "androiddebugkey",
         "--ks-pass", "pass:android", "--key-pass", "pass:android", "--out", apk, work / "aligned.apk"])
    run([tool("apksigner"), "verify", "--verbose", apk])
    run([tool("zipalign"), "-c", "-P", "16", "4", apk])
    manifest = subprocess.check_output([tool("aapt"), "dump", "xmltree", apk, "AndroidManifest.xml"], text=True)
    for expected in ("android:allowBackup(0x01010280)=(type 0x12)0x0", "android:networkSecurityConfig",
                     "com.longbridge.nsh.AppActivity", "dev.looklook.next.SessionApplication"):
        if expected not in manifest:
            raise RuntimeError("Missing from USB trial manifest: " + expected)
    print("Verified", apk)
