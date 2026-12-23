"""Packs the Linux build: zeux-linux/{zeux and its plugins (mode 755), themes/, fonts/, README.txt} into a .tar.gz.
fonts/ is the bundled font (fonts/bundled, from scripts/build-font.*), left out if it wasn't built."""
import io, os, sys, tarfile, time

binary, themes, out = sys.argv[1:4]
fonts = sys.argv[4] if len(sys.argv) > 4 else None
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
    # the plugins that come with it, beside it
    for plugin in ("zeux-irc", "zeux-stoat", "zeux-fluxer"):
        add(tar, "zeux-linux/" + plugin, path=os.path.join(os.path.dirname(binary), plugin), mode=0o755)
    add(tar, "zeux-linux/README.txt", data=README.encode())
    for root, _, files in os.walk(themes):
        for f in sorted(files):
            p = os.path.join(root, f)
            rel = os.path.relpath(p, os.path.dirname(themes.rstrip("/\\")) or ".").replace("\\", "/")
            add(tar, "zeux-linux/" + rel, path=p)
    if fonts and os.path.isfile(os.path.join(fonts, "family.txt")):
        for f in sorted(os.listdir(fonts)):
            add(tar, "zeux-linux/fonts/" + f, path=os.path.join(fonts, f))
    else:
        print("note: no bundled font (scripts/build-font.*), the package uses system fonts")
print("packed", out, os.path.getsize(out), "bytes")
