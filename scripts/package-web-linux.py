"""Packs the Linux build of the browser plugins share (crates/zeux-web, docs/PLAN.md 9.2) and of the
plugins that need it, a folder each, in a .tar.gz to unpack in plugins/ in Zeux's folder. `libcef` is
CEF's library without its debug symbols (strip): 285 MB instead of 1.5 GB."""
import os, sys, tarfile

built, libcef, discord, crates, out = sys.argv[1:6]
README = """The browser that Zeux's plugins share, and Discord (web), for Linux x86_64

Unpack both in plugins/ in Zeux's folder: Zeux shows them in Settings, Plugins.
    mkdir -p ~/.config/zeux/plugins && tar -xzf {name} -C ~/.config/zeux/plugins

The browser needs what Chromium needs: GTK's libraries, NSS, CUPS, ALSA and libgbm. Every desktop
install has most of them; ldd web/zeux_web says which are missing.

It runs in Chromium's sandbox, for which the system must let a program make a namespace of its own.
Ubuntu 23.10 and newer don't: there, give the sandbox's own helper its rights once:
    sudo chown root:root web/chrome-sandbox && sudo chmod 4755 web/chrome-sandbox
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
    add(tar, "web/zeux_web", os.path.join(built, "zeux-web"), 0o755)
    add(tar, "web/chrome-sandbox", os.path.join(built, "chrome-sandbox"), 0o755)
    add(tar, "web/libcef.so", libcef, 0o755)
    # (without what a page does without: SwiftShader and Vulkan, 3D)
    for f in ("icudtl.dat", "v8_context_snapshot.bin", "resources.pak", "chrome_100_percent.pak", "chrome_200_percent.pak", "CREDITS.html"):
        add(tar, "web/" + f, os.path.join(built, f))
    add(tar, "web/locales/en-US.pak", os.path.join(built, "locales", "en-US.pak"))
    for name, crate in ("discord-web", "zeux-discord-web"), ("web", "zeux-web"):
        for f in ("plugin.toml", "icon.svg"):
            add(tar, f"{name}/{f}", os.path.join(crates, crate, f))
    readme = os.path.join(os.path.dirname(out), "README-web-linux.txt")
    with open(readme, "w", encoding="utf-8", newline="") as f:
        f.write(README.format(name=os.path.basename(out)))
    add(tar, "web/README.txt", readme)
    os.remove(readme)
print("packed", out, os.path.getsize(out) // 1_000_000, "MB")
