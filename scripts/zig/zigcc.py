"""Linker/compiler wrapper: `zig cc` for x86_64 Linux with glibc 2.31 (Ubuntu 20.04, Debian 11 and
anything newer), so Zeux's Linux build can be made on Windows or macOS without a Linux machine.
scripts/build-linux.ps1 points cargo at it; it drops the few rustc arguments zig does not accept."""
import os, subprocess, sys, tempfile

TARGET = os.environ.get("ZEUX_ZIG_TARGET", "x86_64-linux-gnu.2.31")


def expand(args):
    out = []
    for a in args:
        if a.startswith("@") and os.path.isfile(a[1:]):
            with open(a[1:], encoding="utf-8") as f:
                out += [l.strip().strip('"') for l in f.read().splitlines() if l.strip()]
        else:
            out.append(a)
    return out


def keep(a):
    if a.startswith("--target=") or a in ("-m64",):
        return None
    if a == "-lgcc_s":
        return "-lunwind"  # zig ships libunwind instead of libgcc_s
    if a in ("-Wl,-O1", "-Wl,--no-undefined-version", "-Wl,-znostart-stop-gc", "-Wl,-z,nostart-stop-gc"):
        return None
    return a


def by_path(args):
    """A shared library that isn't the system's (CEF, for crates/zeux-web) by its path: on Windows
    zig 0.17 finds `-lcef` in its folder, then asks lld for it in a way lld doesn't know there."""
    dirs = [n if a == "-L" else a[2:] for a, n in zip(args, args[1:] + [""]) if a.startswith("-L")]
    found = lambda name: next((p for p in (os.path.join(d, f"lib{name}.so") for d in dirs) if os.path.isfile(p)), None)
    return [a.startswith("-l") and found(a[2:]) or a for a in args]


args = by_path([k for k in (keep(a) for a in expand(sys.argv[1:])) if k is not None])
tool = os.environ.get("ZEUX_ZIG_TOOL", "cc")
args = (["-target", TARGET] if tool in ("cc", "c++") else []) + args
if tool in ("cc", "c++"):
    # Windows caps a command line at 32 KiB; a link has more than that, so pass a response file.
    quote = lambda a: '"' + a.replace("\\", "\\\\").replace('"', '\\"') + '"'
    fd, rsp = tempfile.mkstemp(suffix=".rsp", text=True)
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        f.write("\n".join(quote(a) for a in args))
    try:
        code = subprocess.call(["zig", tool, "@" + rsp])
    finally:
        os.remove(rsp)
    sys.exit(code)
sys.exit(subprocess.call(["zig", tool] + args))
