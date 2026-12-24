"""Print latest.json for the updater from the .sig files of a release."""
import json
import pathlib
import sys

REPO = "https://github.com/Hixenov/claude-usage-tray"
# Every install type has to be updated with its own kind of file.
PLATFORMS = {
    "windows-x86_64": "_x64-setup.exe",
    "windows-x86_64-msi": "_x64_en-US.msi",
    "darwin-aarch64": "_aarch64.app.tar.gz",
    "darwin-x86_64": "_x64.app.tar.gz",
    "linux-x86_64": "_amd64.AppImage",
}


def manifest(tag, signatures):
    platforms = {}
    for platform, suffix in PLATFORMS.items():
        names = [n for n in signatures if n.endswith(suffix + ".sig")]
        if len(names) != 1:
            sys.exit(f"{platform}: expected one signature for *{suffix}, found {names}")
        platforms[platform] = {
            "signature": signatures[names[0]].strip(),
            "url": f"{REPO}/releases/download/{tag}/{names[0][:-4]}",
        }
    return {
        "version": tag.removeprefix("v"),
        "notes": f"{REPO}/releases/tag/{tag}",
        "platforms": platforms,
    }


if __name__ == "__main__":
    tag, folder = sys.argv[1:]
    found = {p.name: p.read_text() for p in pathlib.Path(folder).glob("*.sig")}
    print(json.dumps(manifest(tag, found), indent=2))
