"""Electron for crates/zeux-web (docs/PLAN.md 9.2), as the project itself gives it out: downloads it,
checks it against the hash here, and lays out in `out` what the browser needs of it, with the app in
crates/zeux-web/app in it.

    python -I scripts/electron.py win32-x64|linux-x64 <out>

A newer one: change VERSION and both hashes (SHASUMS256.txt of the release)."""
import hashlib, os, shutil, sys, urllib.request, zipfile

# Its Chromium's security fixes come with it: raise it often.
VERSION = "45.8.2"
SHA256 = {
    "win32-x64": "995589212d0daceb6e37e828dcc565765c343aba9bf2b7acbc4f912c8b1be3b3",
    "linux-x64": "fac4e412c83c71d4fe78c098aba46486db84e76e7511bce28dfe914ee2c737a3",
}
# What a page without 3D does without. (d3dcompiler, vulkan, SwiftShader)
LEFT_OUT = ("dxcompiler", "dxil", "d3dcompiler", "vulkan", "vk_swiftshader", "libvulkan", "libvk_swiftshader", "electron_wer", "resources/default_app")
# What the program can do besides (https://www.electronjs.org/docs/latest/tutorial/fuses), in their
# order: run any script as Node (no), seal the cookies with the user's key (yes), take Node's options
# from the environment (no), be debugged (no), check its archive (as it is), take its app from an
# archive only (no), have a snapshot of its own (no), more for file:// pages (no).
FUSES = "0100r000"
SENTINEL = b"dL7pKGdnNz796PbbjQWNKmHXBZaB9tsX"

root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def download(platform):
    name = f"electron-v{VERSION}-{platform}.zip"
    path = os.path.join(root, "target", "electron-dl", name)
    if not os.path.exists(path):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        print("downloading", name)
        with urllib.request.urlopen(f"https://github.com/electron/electron/releases/download/v{VERSION}/{name}") as r, open(path + ".part", "wb") as f:
            shutil.copyfileobj(r, f, 1 << 20)
        os.replace(path + ".part", path)
    with open(path, "rb") as f:
        found = hashlib.file_digest(f, "sha256").hexdigest() if hasattr(hashlib, "file_digest") else hashed(f)
    if found != SHA256[platform]:
        sys.exit(f"{path} isn't Electron {VERSION} as it was given out ({found}): it isn't used")
    return path


def hashed(f):
    h = hashlib.sha256()
    for piece in iter(lambda: f.read(1 << 20), b""):
        h.update(piece)
    return h.hexdigest()


def set_fuses(program):
    with open(program, "rb") as f:
        b = f.read()
    at = b.find(SENTINEL)
    # (their version, how many there are, then one character each)
    if at < 0 or b.find(SENTINEL, at + 1) >= 0 or b[at + len(SENTINEL)] != 1:
        sys.exit("this Electron's fuses aren't where they were: look at FUSES")
    start, count = at + len(SENTINEL) + 2, b[at + len(SENTINEL) + 1]
    now = b[start:start + count].decode()
    want = "".join(now[i] if i >= len(FUSES) or FUSES[i] == "r" else FUSES[i] for i in range(count))
    with open(program, "r+b") as f:
        f.seek(start)
        f.write(want.encode())
    print("fuses", now, "->", want)


def main(platform, out):
    path = download(platform)
    shutil.rmtree(out, ignore_errors=True)
    os.makedirs(out)
    exe = ".exe" if platform.startswith("win32") else ""
    with zipfile.ZipFile(path) as z:
        for i in z.infolist():
            if i.is_dir() or i.filename.startswith(LEFT_OUT) or i.filename.startswith("locales/") and i.filename != "locales/en-US.pak":
                continue
            # (zipfile keeps names inside `out`)
            to = z.extract(i, out)
            if i.external_attr >> 16 & 0o111:
                os.chmod(to, 0o755)
    program = os.path.join(out, "zeux-browser" + exe)
    os.replace(os.path.join(out, "electron" + exe), program)
    set_fuses(program)
    shutil.copytree(os.path.join(root, "crates", "zeux-web", "app"), os.path.join(out, "resources", "app"))
    shutil.copyfile(os.path.join(root, "ui", "icons", "zeux.png"), os.path.join(out, "resources", "app", "icon.png"))
    size = sum(os.path.getsize(os.path.join(d, f)) for d, _, fs in os.walk(out) for f in fs)
    print(f"Electron {VERSION} for {platform} in {out}: {size / 1e6:.0f} MB")


main(*sys.argv[1:3])
