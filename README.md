# System Manager (`Kompyuter boshqaruvi`)

Lightweight (~700 KB) native **Rust + GTK3** desktop utility for Linux with automatic Downloads organization, an in-app file manager, and a value-free `.env` / secrets finder — zero Electron bloat.

![Overview](assets/overview.png)

## Features

- **Live Disk & Health Overview** — real-time `/` and workspace usage with smooth progress bars, boot-check status, Git protection check, and backup folder verification.
- **Automatic Downloads Organizer (`auto_organize.py`)** — sorts new files into `Documents`, `Images`, `Videos`, `Audio`, `Archives`, `Installers`, `Code`, and `Other` using `systemd.path` (`inotify`) + fallback `systemd.timer`. Moves stale partial downloads (`7+` days, not open in any process) to `_Quarantine/` instead of deleting them.
- **Built-in File Manager** — browse all 9 categories inside the app with:
  - Individual checkboxes & **Select All**
  - Non-blocking background **search & filter** (by filename, dynamic extension, and 6 sort modes) with `AtomicU64` cancellation and 500-row render cap so large folders never freeze the UI
  - **Open**, **Rename**, **Move** (atomic, non-overwriting), **Safe Delete** (Quarantine or permanent), **Copy path**, and **Open in Terminal**
- **Secrets Finder (`secrets` CLI)** — indexes `.env*` files across your projects and searches by key or project name in ~0.06s **without ever displaying secret values**. Optional GPG public-key vault encryption.
- **Smart `git clone` (`gclone`)** — clones `user/repo` directly into your configured `projects_dir`.
- **Universal Config (`~/.config/system-manager/config.toml`)** — zero hardcoded user paths; auto-created with sensible defaults on first launch.
- **Bilingual UI (`UZ / EN`)** — switch between Uzbek and English in one click from the header bar.

## Screenshots

| Files & Categories | In-App File Browser |
| :---: | :---: |
| ![Files](assets/files.png) | ![Browser](assets/browser.png) |

## Installation

### Option 1: Install `.deb` package (Ubuntu / Debian)
```bash
sudo dpkg -i dist/system-manager_1.0.0_amd64.deb
sudo apt-get install -f   # if any dependency is missing
```

### Option 2: Build from source
```bash
sudo apt install libgtk-3-dev pkg-config python3 gnupg
cargo build --release
install -Dm755 target/release/system-manager ~/.local/bin/system-manager
```

## Configuration

Edit `~/.config/system-manager/config.toml` (auto-created on first run):

```toml
language = "en" # or "uz"
downloads_dir = "~/Downloads"
workspace_dir = "~/Projects"
projects_dir = "~/Projects"
backups_dir = "~/Backups"
secrets_dir = "~/.local/share/system-manager/secrets"
```

## CLI Tools Included

- `auto_organize.py [--dry-run] [--cleanup] [--status]`
- `secrets {scan|list|search|import|show|export|audit|set-key}`
- `gclone <github-url | user/repo> [folder-name]`

## License

MIT
