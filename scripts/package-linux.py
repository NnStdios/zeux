"""Packs the Linux build: zeux-linux/{zeux (mode 755), themes/, README.txt} into a .tar.gz."""
import io, os, sys, tarfile, time

binary, themes, out = sys.argv[1:4]
README = """Zeux (UI prototype, mock data) for Linux x86_64

Run:   ./zeux
Needs: glibc 2.31+ (Ubuntu 20.04, Debian 11, Fedora 32 or newer), OpenGL/EGL drivers (Mesa or
       the GPU vendor's), libxkbcommon and fontconfig. Every desktop install has them.
Works on Wayland and X11.

If it does not start, run it from a terminal and send what it prints.
Software rendering instead of the GPU:  SLINT_BACKEND=winit-software ./zeux
Your own themes: put .toml files into themes/ next to zeux (see the example there).
"""


def add(tar, name, data=None, path=None, mode=0o644):
    info = tarfile.TarInfo(name)
    info.mode = mode
    info.mtime = int(time.time())
    if path:
        data = open(path, "rb").read()
    info.size = len(data)
    tar.addfile(info, io.BytesIO(data))


with tarfile.open(out, "w:gz") as tar:
    d = tarfile.TarInfo("zeux-linux")
    d.type, d.mode, d.mtime = tarfile.DIRTYPE, 0o755, int(time.time())
    tar.addfile(d)
    add(tar, "zeux-linux/zeux", path=binary, mode=0o755)
    add(tar, "zeux-linux/README.txt", data=README.encode())
    for root, _, files in os.walk(themes):
        for f in sorted(files):
            p = os.path.join(root, f)
            rel = os.path.relpath(p, os.path.dirname(themes.rstrip("/\\")) or ".").replace("\\", "/")
            add(tar, "zeux-linux/" + rel, path=p)
print("packed", out, os.path.getsize(out), "bytes")
