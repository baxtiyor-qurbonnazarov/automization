#!/usr/bin/env python3
from __future__ import annotations

import argparse
import fcntl
import logging
import os
import shutil
import stat as stat_mod
import subprocess
import sys
import time
from logging.handlers import RotatingFileHandler
from pathlib import Path

try:
    import tomllib
except ImportError:
    tomllib = None

HOME = Path.home()
CONFIG_FILE = HOME / ".config" / "system-manager" / "config.toml"


def _load_simple_toml(path: Path) -> dict[str, str]:
    data: dict[str, str] = {}
    if not path.is_file():
        return data
    if tomllib is not None:
        try:
            raw = tomllib.loads(path.read_text(encoding="utf-8"))
            return {str(k): str(v) for k, v in raw.items() if isinstance(v, (str, int, float, bool))}
        except Exception:
            pass
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        line = line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        k, v = line.split("=", 1)
        data[k.strip()] = v.strip().strip('"').strip("'")
    return data


def _detect_downloads_dir() -> Path:
    try:
        res = subprocess.run(
            ["xdg-user-dir", "DOWNLOAD"],
            capture_output=True,
            text=True,
            timeout=2,
            check=False,
        )
        out = res.stdout.strip()
        if res.returncode == 0 and out and Path(out).is_dir():
            return Path(out)
    except OSError:
        pass
    return HOME / "Downloads"


_CFG = _load_simple_toml(CONFIG_FILE)
DOWNLOADS_DIR = Path(_CFG.get("downloads_dir", str(_detect_downloads_dir()))).expanduser()
LOG_FILE = HOME / ".local" / "share" / "auto_organize.log"
LOCK_FILE = Path(os.environ.get("XDG_RUNTIME_DIR", "/tmp")) / "auto_organize.lock"

COMPOUND_EXTENSIONS = (".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst")

CATEGORY_MAP: dict[str, tuple[str, ...]] = {
    "Documents": (
        ".pdf", ".doc", ".docx", ".odt", ".rtf",
        ".xls", ".xlsx", ".ods", ".csv",
        ".ppt", ".pptx", ".odp", ".txt", ".md", ".epub",
    ),
    "Images": (
        ".png", ".jpg", ".jpeg", ".webp", ".gif",
        ".bmp", ".svg", ".ico", ".heic", ".tiff", ".avif",
    ),
    "Videos": (
        ".mp4", ".mkv", ".avi", ".mov", ".webm", ".flv", ".wmv", ".m4v",
    ),
    "Audio": (
        ".mp3", ".wav", ".flac", ".ogg", ".m4a", ".aac", ".opus", ".wma",
    ),
    "Archives": (
        ".zip", ".tar", ".gz", ".xz", ".bz2", ".7z", ".rar", ".tgz", ".zst",
        *COMPOUND_EXTENSIONS,
    ),
    "Installers": (
        ".deb", ".rpm", ".appimage", ".exe", ".msi", ".apk", ".iso", ".snap", ".flatpakref",
    ),
    "Code": (
        ".py", ".js", ".ts", ".tsx", ".jsx", ".dart", ".java", ".kt",
        ".go", ".rs", ".c", ".cpp", ".h", ".sql", ".sh", ".json",
        ".yaml", ".yml", ".toml", ".xml", ".html", ".css",
    ),
}

EXT_TO_CATEGORY: dict[str, str] = {
    ext: category
    for category, exts in CATEGORY_MAP.items()
    for ext in exts
}

IGNORED_EXTENSIONS = frozenset({
    ".crdownload", ".part", ".tmp", ".download",
    ".partial", ".opdownload", ".aria2",
})

MIN_FILE_AGE_SECONDS = 10
THUMBNAIL_MAX_AGE_DAYS = 30
PARTIAL_MAX_AGE_DAYS = 7
MIN_FREE_BYTES = 100 * 1024 * 1024
QUARANTINE_DIR_NAME = "_Quarantine"


def setup_logging() -> None:
    LOG_FILE.parent.mkdir(parents=True, exist_ok=True)
    handler = RotatingFileHandler(
        LOG_FILE,
        maxBytes=1_048_576,
        backupCount=3,
        encoding="utf-8",
    )
    handler.setFormatter(logging.Formatter("%(asctime)s [%(levelname)s] %(message)s"))
    root = logging.getLogger()
    root.setLevel(logging.INFO)
    root.handlers.clear()
    root.addHandler(handler)


def split_stem_and_suffix(filename: str) -> tuple[str, str]:
    lower = filename.lower()
    for ext in COMPOUND_EXTENSIONS:
        if lower.endswith(ext) and len(filename) > len(ext):
            return filename[: -len(ext)], filename[-len(ext) :]
    dot = filename.rfind(".")
    if dot <= 0:
        return filename, ""
    return filename[:dot], filename[dot:]


def get_category(filename: str) -> str:
    _, ext = split_stem_and_suffix(filename)
    return EXT_TO_CATEGORY.get(ext.lower(), "Other")


def unique_destination(dest_dir: Path, filename: str) -> Path:
    candidate = dest_dir / filename
    if not candidate.exists() and not candidate.is_symlink():
        return candidate

    stem, suffix = split_stem_and_suffix(filename)
    counter = 1
    while True:
        candidate = dest_dir / f"{stem}_{counter}{suffix}"
        if not candidate.exists() and not candidate.is_symlink():
            return candidate
        counter += 1


def notify_error(title: str, message: str) -> None:
    if shutil.which("notify-send"):
        try:
            subprocess.run(
                ["notify-send", "-u", "normal", title, message],
                check=False,
                timeout=3,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        except OSError:
            pass


def collect_open_paths() -> set[str]:
    """Barcha ochiq fayl yo'llarini bir marta /proc/*/fd dan yig'adi."""
    open_paths: set[str] = set()
    try:
        pids = os.scandir("/proc")
    except OSError:
        return open_paths

    with pids:
        for proc_entry in pids:
            if not proc_entry.name.isdigit():
                continue
            fd_path = f"/proc/{proc_entry.name}/fd"
            try:
                with os.scandir(fd_path) as fds:
                    for fd in fds:
                        try:
                            target = os.readlink(fd.path)
                            if target.startswith("/"):
                                open_paths.add(target)
                        except OSError:
                            continue
            except OSError:
                continue
    return open_paths


def has_enough_space(dest_dir: Path, required_bytes: int) -> bool:
    dest_dir.mkdir(parents=True, exist_ok=True)
    return shutil.disk_usage(dest_dir).free >= (required_bytes + MIN_FREE_BYTES)


def safe_move(src: Path, dest_dir: Path, size_hint: int | None = None) -> Path:
    dest_dir.mkdir(parents=True, exist_ok=True)
    for _ in range(100):
        dest = unique_destination(dest_dir, src.name)
        try:
            os.link(src, dest)
            src.unlink()
            return dest
        except FileExistsError:
            continue
        except OSError:
            if dest.exists() or dest.is_symlink():
                continue
            req = size_hint if size_hint is not None else src.stat().st_size
            if not has_enough_space(dest_dir, req):
                raise RuntimeError(f"Diskda yetarli bo'sh joy yo'q: {dest_dir}")
            shutil.move(str(src), str(dest))
            return dest
    raise RuntimeError(f"Unikal nom topilmadi: {src.name}")


def organize_downloads(dry_run: bool = False) -> int:
    try:
        it = os.scandir(DOWNLOADS_DIR)
    except OSError:
        logging.warning("Downloads papkasi topilmadi: %s", DOWNLOADS_DIR)
        return 0

    now = time.time()
    moved = 0

    with it:
        entries = list(it)

    for entry in entries:
        name = entry.name
        if name.startswith("."):
            continue
        try:
            if not entry.is_file(follow_symlinks=False):
                continue
            _, ext = split_stem_and_suffix(name)
            if ext.lower() in IGNORED_EXTENSIONS:
                continue
            stat = entry.stat(follow_symlinks=False)
        except OSError:
            continue

        if (now - stat.st_mtime) < MIN_FILE_AGE_SECONDS:
            continue

        category = EXT_TO_CATEGORY.get(ext.lower(), "Other")
        dest_dir = DOWNLOADS_DIR / category
        src = Path(entry.path)

        if dry_run:
            dest = unique_destination(dest_dir, name)
            print(f"[DRY-RUN] {name} -> {category}/{dest.name}")
            moved += 1
            continue

        try:
            dest = safe_move(src, dest_dir, size_hint=stat.st_size)
            logging.info("Ko'chirildi: %s -> %s/%s", name, category, dest.name)
            moved += 1
        except (OSError, RuntimeError) as exc:
            logging.error("Ko'chirishda xato (%s): %s", name, exc)
            notify_error("Auto Organize xatosi", f"{name}: {exc}")

    return moved


def cleanup_temp_files(dry_run: bool = False) -> int:
    now = time.time()
    removed = 0

    thumb_dir = HOME / ".cache" / "thumbnails"
    if thumb_dir.exists() and not thumb_dir.is_symlink():
        cutoff = now - THUMBNAIL_MAX_AGE_DAYS * 86400
        for root, _, files in os.walk(thumb_dir, followlinks=False):
            for fname in files:
                fpath = os.path.join(root, fname)
                try:
                    st = os.lstat(fpath)
                    if not stat_mod.S_ISREG(st.st_mode):
                        continue
                    if st.st_mtime < cutoff:
                        if dry_run:
                            print(f"[DRY-RUN] O'chirish (thumbnail): {fpath}")
                        else:
                            os.unlink(fpath)
                        removed += 1
                except OSError:
                    continue

    stale_partials: list[tuple[Path, int]] = []
    if DOWNLOADS_DIR.exists():
        cutoff_partial = now - PARTIAL_MAX_AGE_DAYS * 86400
        try:
            with os.scandir(DOWNLOADS_DIR) as it:
                for entry in it:
                    name = entry.name
                    if name.startswith("."):
                        continue
                    try:
                        if not entry.is_file(follow_symlinks=False):
                            continue
                        _, ext = split_stem_and_suffix(name)
                        if ext.lower() not in IGNORED_EXTENSIONS:
                            continue
                        st = entry.stat(follow_symlinks=False)
                        if st.st_mtime < cutoff_partial:
                            stale_partials.append((Path(entry.path), st.st_size))
                    except OSError:
                        continue
        except OSError:
            pass

    if stale_partials:
        open_paths = collect_open_paths()
        quarantine_dir = DOWNLOADS_DIR / QUARANTINE_DIR_NAME
        for fpath, fsize in stale_partials:
            try:
                if str(fpath.resolve()) in open_paths:
                    logging.info("Chala fayl hali ochiq, o'tkazib yuborildi: %s", fpath.name)
                    continue
                if dry_run:
                    print(f"[DRY-RUN] Karantin (chala fayl): {fpath.name} -> {QUARANTINE_DIR_NAME}/")
                else:
                    dest = safe_move(fpath, quarantine_dir, size_hint=fsize)
                    logging.info("Karantinga olindi (o'chirilmadi): %s -> %s/%s", fpath.name, QUARANTINE_DIR_NAME, dest.name)
                removed += 1
            except (OSError, RuntimeError) as exc:
                logging.error("Karantinga olishda xato (%s): %s", fpath.name, exc)

    return removed


def read_last_lines(path: Path, max_lines: int = 5, max_bytes: int = 8192) -> list[str]:
    if not path.exists():
        return []
    with open(path, "rb") as fh:
        fh.seek(0, os.SEEK_END)
        size = fh.tell()
        fh.seek(max(0, size - max_bytes), os.SEEK_SET)
        data = fh.read().decode("utf-8", errors="replace")
    return data.splitlines()[-max_lines:]


def print_status() -> None:
    print(f"Downloads: {DOWNLOADS_DIR.resolve()}")
    if DOWNLOADS_DIR.exists():
        for cat in (*CATEGORY_MAP.keys(), "Other"):
            cdir = DOWNLOADS_DIR / cat
            if cdir.is_dir():
                with os.scandir(cdir) as it:
                    count = sum(1 for e in it if e.is_file(follow_symlinks=False))
                print(f"  {cat:<12} {count} ta fayl")
    lines = read_last_lines(LOG_FILE, max_lines=5)
    if lines:
        print("\nOxirgi 5 ta yozuv:")
        for line in lines:
            print(f"  {line}")


def acquire_lock():
    LOCK_FILE.parent.mkdir(parents=True, exist_ok=True)
    lock_fh = open(LOCK_FILE, "w", encoding="utf-8")
    try:
        fcntl.flock(lock_fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        lock_fh.close()
        return None
    return lock_fh


def main() -> int:
    parser = argparse.ArgumentParser(description="Avtomatik Linux fayl tartiblagich")
    parser.add_argument("--dry-run", action="store_true", help="O'zgartirmasdan faqat ko'rsatish")
    parser.add_argument("--cleanup", action="store_true", help="Eski thumbnail va chala yuklamalarni tozalash")
    parser.add_argument("--status", action="store_true", help="Joriy holat va oxirgi loglarni ko'rsatish")
    args = parser.parse_args()

    if args.status:
        print_status()
        return 0

    setup_logging()
    lock_fh = acquire_lock()
    if lock_fh is None:
        return 0

    try:
        moved = organize_downloads(dry_run=args.dry_run)
        cleaned = cleanup_temp_files(dry_run=args.dry_run) if args.cleanup else 0
        if args.dry_run:
            print(f"Jami tartiblanadigan: {moved}, tozalanadigan: {cleaned}")
        return 0
    finally:
        fcntl.flock(lock_fh.fileno(), fcntl.LOCK_UN)
        lock_fh.close()


if __name__ == "__main__":
    sys.exit(main())
