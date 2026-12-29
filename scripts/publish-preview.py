#!/usr/bin/env python3
"""Copy a screenshot into Codey Remote's private preview directory and print Markdown."""

import argparse
import os
from pathlib import Path
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("--alt", default="Preview")
    args = parser.parse_args()
    source = args.image
    if not source.is_file() or source.suffix.lower() not in {
        ".png", ".jpg", ".jpeg", ".webp", ".gif"
    }:
        parser.error("Choose a PNG, JPEG, WebP or GIF file.")
    limit = 16 * 1024 * 1024
    with source.open("rb") as stream:
        data = stream.read(limit + 1)
    if not data or len(data) > limit:
        parser.error("The image must be nonempty and at most 16 MiB.")
    home = Path(os.environ.get("CODEX_HOME") or Path.home() / ".codex")
    directory = home / "tmp" / "codey-previews"
    if directory.parent.is_symlink() or directory.is_symlink():
        parser.error("The preview directory cannot be a symbolic link.")
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(
        dir=directory, prefix="preview-", suffix=source.suffix.lower(), delete=False
    ) as output:
        output.write(data)
    label = " ".join(args.alt.split()).replace("[", "(").replace("]", ")")
    print(f"![{label}](sandbox:/tmp/{Path(output.name).name})")


if __name__ == "__main__":
    main()
