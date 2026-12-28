#!/usr/bin/env python3
"""Restore tracked files' mtimes to their last git commit timestamp.

actions/checkout sets every checked-out file's mtime to the current wall-clock
time, which invalidates Cargo fingerprint checks for unchanged workspace crates
when target/ is restored from cache. Restoring mtimes to whole-second commit
timestamps lets Cargo reuse cached build artifacts on Linux, macOS, and Windows.
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import subprocess
import sys


def get_tracked_files(repo_root: Path) -> set[str]:
    output = subprocess.check_output(["git", "-C", str(repo_root), "ls-files", "-z"])
    return {
        raw.decode("utf-8", errors="surrogateescape")
        for raw in output.split(b"\x00")
        if raw
    }


def get_head_timestamp(repo_root: Path) -> int:
    output = subprocess.check_output(
        ["git", "-C", str(repo_root), "show", "-s", "--format=%ct", "HEAD"],
        text=True,
    )
    return int(output.strip())


def compute_mtimes(repo_root: Path, tracked: set[str]) -> tuple[dict[str, int], int]:
    remaining = set(tracked)
    mtimes: dict[str, int] = {}
    if not remaining:
        return mtimes, 0

    proc = subprocess.Popen(
        [
            "git",
            "-C",
            str(repo_root),
            "log",
            "-m",
            "--first-parent",
            "--format=tformat:%x00TS:%ct",
            "--name-only",
            "-z",
            "--no-renames",
        ],
        stdout=subprocess.PIPE,
    )
    assert proc.stdout is not None

    terminated_early = False
    cur_ts: int | None = None
    buf = b""
    try:
        while True:
            chunk = proc.stdout.read(1 << 20)
            if not chunk:
                break
            buf += chunk
            parts = buf.split(b"\x00")
            buf = parts.pop()
            for token in parts:
                token = token.lstrip(b"\n")
                if not token:
                    continue
                if token.startswith(b"TS:"):
                    cur_ts = int(token[3:])
                elif cur_ts is not None:
                    path = token.decode("utf-8", errors="surrogateescape")
                    if path in remaining:
                        mtimes[path] = cur_ts
                        remaining.discard(path)
                        if not remaining:
                            terminated_early = True
                            break
            if terminated_early:
                break

        if not terminated_early and buf:
            token = buf.lstrip(b"\n")
            if token and not token.startswith(b"TS:") and cur_ts is not None:
                path = token.decode("utf-8", errors="surrogateescape")
                if path in remaining:
                    mtimes[path] = cur_ts
                    remaining.discard(path)
    finally:
        proc.stdout.close()
        if terminated_early:
            proc.terminate()
        ret = proc.wait()

    if not terminated_early and ret != 0:
        raise RuntimeError(f"git log exited with status {ret}")

    fallback_count = len(remaining)
    if remaining:
        head_ts = get_head_timestamp(repo_root)
        for path in remaining:
            mtimes[path] = head_ts

    return mtimes, fallback_count


def apply_mtimes(repo_root: Path, mtimes: dict[str, int]) -> int:
    updated = 0
    for rel_path, ts in mtimes.items():
        full_path = repo_root / rel_path
        if (
            os.path.lexists(full_path)
            and not os.path.islink(full_path)
            and os.path.isfile(full_path)
        ):
            os.utime(full_path, (ts, ts))
            updated += 1
    return updated


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--repo-root",
        default=".",
        help="Path to the git repository root (default: current directory).",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Compute and report counts without modifying file timestamps.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    repo_root = Path(args.repo_root).resolve()

    tracked = get_tracked_files(repo_root)
    mtimes, fallback_count = compute_mtimes(repo_root, tracked)

    if args.dry_run:
        print(
            f"[dry-run] Would restore git commit mtimes for {len(mtimes)} files "
            f"({fallback_count} fallback)"
        )
        return 0

    updated = apply_mtimes(repo_root, mtimes)
    print(
        f"Restored git commit mtimes for {updated} files ({fallback_count} fallback)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
