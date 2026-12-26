"""Packs zeux-web's Linux build (crates/zeux-web, docs/PLAN.md 9.2) as discord-web/ in a .tar.gz, to
unpack in plugins/ in Zeux's folder. `libcef` is CEF's library without its debug symbols (strip): 285 MB
instead of 1.5 GB."""
import os, sys, tarfile

built, libcef, crate, out = sys.argv[1:5]
README = """Discord (web) for Zeux on Linux x86_64

Unpack it in plugins/ in Zeux's folder, then start Zeux:
    mkdir -p ~/.config/zeux/plugins && tar -xzf {name} -C ~/.config/zeux/plugins

Needs what Chromium needs: GTK's libraries, NSS, CUPS, ALSA and libgbm. Every desktop install has most
of them; ldd discord-web/zeux_web says which are missing.

The browser runs in Chromium's sandbox, for which the system must let a program make a namespace of its
own. Ubuntu 23.10 and newer don't: there, give the sandbox's own helper its rights once:
    sudo chown root:root discord-web/chrome-sandbox && sudo chmod 4755 discord-web/chrome-sandbox
"""


def add(tar, name, path, mode=0o644):
    info = tar.gettarinfo(path, "discord-web/" + name)
    info.mode, info.uid, info.gid, info.uname, info.gname = mode, 0, 0, "", ""
    with open(path, "rb") as f:
        tar.addfile(info, f)


with tarfile.open(out, "w:gz", compresslevel=6) as tar:
    d = tarfile.TarInfo("discord-web")
    d.type, d.mode = tarfile.DIRTYPE, 0o755
    tar.addfile(d)
    add(tar, "zeux_web", os.path.join(built, "zeux-web"), 0o755)
    add(tar, "chrome-sandbox", os.path.join(built, "chrome-sandbox"), 0o755)
    add(tar, "libcef.so", libcef, 0o755)
    # (without what a page does without: SwiftShader and Vulkan, 3D)
    for f in ("icudtl.dat", "v8_context_snapshot.bin", "resources.pak", "chrome_100_percent.pak", "chrome_200_percent.pak", "CREDITS.html"):
        add(tar, f, os.path.join(built, f))
    add(tar, "locales/en-US.pak", os.path.join(built, "locales", "en-US.pak"))
    for f in ("plugin.toml", "icon.svg"):
        add(tar, f, os.path.join(crate, f))
    readme = os.path.join(os.path.dirname(out), "README-web-linux.txt")
    with open(readme, "w", encoding="utf-8", newline="") as f:
        f.write(README.format(name=os.path.basename(out)))
    add(tar, "README.txt", readme)
    os.remove(readme)
print("packed", out, os.path.getsize(out) // 1_000_000, "MB")
