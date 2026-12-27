"""Packs the Linux build of the browser plugins share (crates/zeux-web, docs/PLAN.md 9.2) and of the
plugins that need it, a folder each, in a .tar.gz to unpack in plugins/ in Zeux's folder. `browser` is
Electron, as scripts/electron.py lays it out."""
import os, sys, tarfile

web, browser, discord, crates, out = sys.argv[1:6]
README = """The browser that Zeux's plugins share, and Discord, for Linux x86_64

Unpack both in plugins/ in Zeux's folder: Zeux shows them in Settings, Plugins.
    mkdir -p ~/.config/zeux/plugins && tar -xzf {name} -C ~/.config/zeux/plugins

The browser needs what Chromium needs: GTK's libraries, NSS, CUPS, ALSA and libgbm. Every desktop
install has most of them; ldd web/browser/zeux-browser says which are missing.

It runs in Chromium's sandbox, for which the system must let a program make a namespace of its own.
Ubuntu 23.10 and newer don't: there, give the sandbox's own helper its rights once:
    sudo chown root:root web/browser/chrome-sandbox && sudo chmod 4755 web/browser/chrome-sandbox
"""


def folder(tar, name):
    d = tarfile.TarInfo(name)
    d.type, d.mode = tarfile.DIRTYPE, 0o755
    tar.addfile(d)


def add(tar, name, path, mode=0o644):
    info = tar.gettarinfo(path, name)
    info.mode, info.uid, info.gid, info.uname, info.gname = mode, 0, 0, "", ""
    with open(path, "rb") as f:
        tar.addfile(info, f)


with tarfile.open(out, "w:gz", compresslevel=6) as tar:
    folder(tar, "discord-web")
    add(tar, "discord-web/zeux-discord-web", discord, 0o755)
    folder(tar, "web")
    add(tar, "web/zeux_web", web, 0o755)
    for dir, dirs, files in sorted(os.walk(browser)):
        there = "/".join(["web/browser", *os.path.relpath(dir, browser).split(os.sep)]).replace("/.", "")
        folder(tar, there)
        for f in sorted(files):
            # (Windows doesn't know which are programs)
            program = f in ("zeux-browser", "chrome-sandbox", "chrome_crashpad_handler") or ".so" in f
            add(tar, f"{there}/{f}", os.path.join(dir, f), 0o755 if program else 0o644)
    for name, crate in ("discord-web", "zeux-discord-web"), ("web", "zeux-web"):
        for f in ("plugin.toml", "icon.svg"):
            add(tar, f"{name}/{f}", os.path.join(crates, crate, f))
    readme = os.path.join(os.path.dirname(out), "README-web-linux.txt")
    with open(readme, "w", encoding="utf-8", newline="") as f:
        f.write(README.format(name=os.path.basename(out)))
    add(tar, "web/README.txt", readme)
    os.remove(readme)
print("packed", out, os.path.getsize(out) // 1_000_000, "MB")
