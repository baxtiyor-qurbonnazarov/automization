#!/usr/bin/env bash
set -euo pipefail

PROJ="/media/baxtiyor/workspace/projects/system-manager"
TMP_ROOT="$(mktemp -d /tmp/sm_e2e_XXXXXX)"
PASS=0
FAIL=0

cleanup() {
  rm -rf "$TMP_ROOT"
  rm -rf "$PROJ/.deb_stage" "$PROJ/target"
}
trap cleanup EXIT

ok() { echo "  [PASS] $1"; PASS=$((PASS + 1)); }
bad() { echo "  [FAIL] $1"; FAIL=$((FAIL + 1)); }

echo "=== 1. AUTO_ORGANIZE.PY ISOLATED REAL TESTS ==="
FAKE_HOME="$TMP_ROOT/home"
FAKE_DL="$FAKE_HOME/Downloads"
mkdir -p "$FAKE_HOME/.config/system-manager" "$FAKE_DL"
cat > "$FAKE_HOME/.config/system-manager/config.toml" <<EOF
language = "uz"
downloads_dir = "$FAKE_DL"
workspace_dir = "$FAKE_HOME/Workspace"
projects_dir = "$FAKE_HOME/Projects"
backups_dir = "$FAKE_HOME/Backups"
secrets_dir = "$FAKE_HOME/Secrets"
EOF

# Standard, compound, Cyrillic, spaces, no-ext
touch "$FAKE_DL/doc.pdf" "$FAKE_DL/img.png" "$FAKE_DL/vid.mp4" "$FAKE_DL/snd.mp3" \
      "$FAKE_DL/app.deb" "$FAKE_DL/script.py" "$FAKE_DL/noext" \
      "$FAKE_DL/backup.tar.gz" "$FAKE_DL/Тест файл с пробелами.docx" \
      "$FAKE_DL/o'zbekcha hujjat.txt"
touch -d "20 seconds ago" "$FAKE_DL/"*

# Ignored items: partial, fresh, dotfile, symlink
touch "$FAKE_DL/active.crdownload" "$FAKE_DL/active.aria2" "$FAKE_DL/.hidden.pdf"
touch -d "20 seconds ago" "$FAKE_DL/active.crdownload" "$FAKE_DL/active.aria2" "$FAKE_DL/.hidden.pdf"
touch "$FAKE_DL/fresh.png"
ln -s /dev/null "$FAKE_DL/symlink.pdf"

# Stale 10-day-old partial file -> must move to _Quarantine (NOT deleted!)
touch -d "10 days ago" "$FAKE_DL/old_paused.part"

HOME="$FAKE_HOME" XDG_RUNTIME_DIR="$TMP_ROOT" python3 "$HOME/.local/bin/auto_organize.py" --cleanup

[ -f "$FAKE_DL/Documents/doc.pdf" ] && ok "pdf -> Documents" || bad "pdf -> Documents"
[ -f "$FAKE_DL/Images/img.png" ] && ok "png -> Images" || bad "png -> Images"
[ -f "$FAKE_DL/Videos/vid.mp4" ] && ok "mp4 -> Videos" || bad "mp4 -> Videos"
[ -f "$FAKE_DL/Audio/snd.mp3" ] && ok "mp3 -> Audio" || bad "mp3 -> Audio"
[ -f "$FAKE_DL/Installers/app.deb" ] && ok "deb -> Installers" || bad "deb -> Installers"
[ -f "$FAKE_DL/Code/script.py" ] && ok "py -> Code" || bad "py -> Code"
[ -f "$FAKE_DL/Other/noext" ] && ok "noext -> Other" || bad "noext -> Other"
[ -f "$FAKE_DL/Archives/backup.tar.gz" ] && ok "tar.gz -> Archives" || bad "tar.gz -> Archives"
[ -f "$FAKE_DL/Documents/Тест файл с пробелами.docx" ] && ok "Cyrillic + spaces filename" || bad "Cyrillic + spaces filename"
[ -f "$FAKE_DL/Documents/o'zbekcha hujjat.txt" ] && ok "Apostrophe + spaces filename" || bad "Apostrophe + spaces filename"
[ -f "$FAKE_DL/active.crdownload" ] && ok "crdownload ignored" || bad "crdownload ignored"
[ -f "$FAKE_DL/active.aria2" ] && ok "aria2 ignored" || bad "aria2 ignored"
[ -f "$FAKE_DL/.hidden.pdf" ] && ok "dotfile ignored" || bad "dotfile ignored"
[ -f "$FAKE_DL/fresh.png" ] && ok "fresh file (<10s) ignored" || bad "fresh file (<10s) ignored"
[ -L "$FAKE_DL/symlink.pdf" ] && ok "symlink ignored" || bad "symlink ignored"
[ -f "$FAKE_DL/_Quarantine/old_paused.part" ] && ok "10-day .part -> _Quarantine (not deleted)" || bad "10-day .part -> _Quarantine"

# Compound extension collision test
echo "NEW" > "$FAKE_DL/backup.tar.gz"
touch -d "20 seconds ago" "$FAKE_DL/backup.tar.gz"
HOME="$FAKE_HOME" XDG_RUNTIME_DIR="$TMP_ROOT" python3 "$HOME/.local/bin/auto_organize.py"
[ -f "$FAKE_DL/Archives/backup.tar.gz" ] && [ -f "$FAKE_DL/Archives/backup_1.tar.gz" ] \
  && ok "compound collision -> backup_1.tar.gz (no overwrite)" || bad "compound collision"

echo "=== 2. SECRETS CLI ISOLATED REAL TESTS ==="
mkdir -p "$FAKE_HOME/Projects/alpha" "$FAKE_HOME/Projects/beta"
printf "DATABASE_URL=SUPER_SECRET_VALUE_XYZ\nAPI_KEY=TOP_SECRET_123\n" > "$FAKE_HOME/Projects/alpha/.env"
printf "DATABASE_URL=EXAMPLE_ONLY\n" > "$FAKE_HOME/Projects/alpha/.env.example"
printf "REDIS_URL=ANOTHER_SECRET_999\n" > "$FAKE_HOME/Projects/beta/.env.local"

HOME="$FAKE_HOME" python3 "$HOME/.local/bin/secrets" scan --index-only >/dev/null
IDX="$FAKE_HOME/Secrets/metadata/index.json"
[ -f "$IDX" ] && ok "index.json created" || bad "index.json created"
[ "$(stat -c '%a' "$IDX")" = "600" ] && ok "index.json mode is 600" || bad "index.json mode is 600"
! grep -q "SUPER_SECRET_VALUE_XYZ\|TOP_SECRET_123\|ANOTHER_SECRET_999" "$IDX" \
  && ok "zero secret values in index.json" || bad "secret value leaked into index.json"
! grep -q ".env.example" "$IDX" && ok ".env.example excluded" || bad ".env.example excluded"

SEARCH_OUT="$(HOME="$FAKE_HOME" python3 "$HOME/.local/bin/secrets" search DATABASE_URL)"
echo "$SEARCH_OUT" | grep -q "alpha/.env" && ! echo "$SEARCH_OUT" | grep -q "SUPER_SECRET_VALUE_XYZ" \
  && ok "search finds key name without value" || bad "search output check"

# Source missing flag test
rm -f "$FAKE_HOME/Projects/beta/.env.local"
HOME="$FAKE_HOME" python3 "$HOME/.local/bin/secrets" scan --index-only >/dev/null
grep -q '"source_missing": true' "$IDX" && ok "deleted .env flagged source_missing" || bad "source_missing flag"

# Vault filename hash collision test
HASH_CHECK="$(python3 -c '
import importlib.util
spec = importlib.util.spec_from_file_location("secrets_mod", "'"$HOME"'/.local/bin/secrets")
import importlib.machinery
loader = importlib.machinery.SourceFileLoader("secrets_mod", "'"$HOME"'/.local/bin/secrets")
spec = importlib.util.spec_from_loader(loader.name, loader)
m = importlib.util.module_from_spec(spec)
loader.exec_module(m)
assert m.safe_vault_filename("a/b") != m.safe_vault_filename("a__b")
print("OK")
')"
[ "$HASH_CHECK" = "OK" ] && ok "vault filename collision-proof (hash)" || bad "vault filename collision-proof"

echo "=== 3. GCLONE CHECK ==="
bash -n "$HOME/.local/bin/gclone" && ok "gclone bash syntax" || bad "gclone bash syntax"

echo "=== 4. RUST UNIT TESTS + RELEASE BUILD + .DEB ==="
cd "$PROJ"
cargo test --quiet && ok "Rust cargo test (all unit tests)" || bad "Rust cargo test"
cargo build --release --quiet && ok "Rust release build (LTO + strip)" || bad "Rust release build"

cp target/release/system-manager "$HOME/.local/bin/system-manager.new"
chmod +x "$HOME/.local/bin/system-manager.new"
mv -f "$HOME/.local/bin/system-manager.new" "$HOME/.local/bin/system-manager"

PKG="$PROJ/.deb_stage/system-manager_1.0.0_amd64"
mkdir -p "$PKG/DEBIAN" "$PKG/usr/bin" "$PKG/usr/share/applications" "$PKG/usr/lib/systemd/user"
cat > "$PKG/DEBIAN/control" <<'EOF'
Package: system-manager
Version: 1.0.0
Section: utils
Priority: optional
Architecture: amd64
Depends: libgtk-3-0, python3, gnupg
Maintainer: Baxtiyor <baxtiyor@local>
Description: Lightweight native Rust+GTK3 Linux system manager
 Disk health overview, automatic Downloads organizer with Quarantine,
 built-in fast file browser, and value-free .env secrets finder.
 Universal ~/.config/system-manager/config.toml with UZ/EN language toggle.
EOF
install -m755 target/release/system-manager "$PKG/usr/bin/system-manager"
install -m755 "$HOME/.local/bin/auto_organize.py" "$PKG/usr/bin/auto_organize.py"
install -m755 "$HOME/.local/bin/secrets" "$PKG/usr/bin/secrets"
install -m755 "$HOME/.local/bin/gclone" "$PKG/usr/bin/gclone"
cat > "$PKG/usr/share/applications/system-manager.desktop" <<'EOF'
[Desktop Entry]
Name=System Manager
Name[uz]=Kompyuter boshqaruvi
Comment=Disk health, auto file organizer, and secrets finder
Comment[uz]=Disk holati, fayllarni avtomatik tartiblash va maxfiy sozlamalar
Exec=/usr/bin/system-manager
Icon=utilities-system-monitor
Terminal=false
Type=Application
Categories=System;
EOF
for u in auto-organize.service auto-organize.path auto-organize.timer; do
  cp "$HOME/.config/systemd/user/$u" "$PKG/usr/lib/systemd/user/$u"
done
sed -i 's|%h/.local/bin/auto_organize.py|/usr/bin/auto_organize.py|' "$PKG/usr/lib/systemd/user/auto-organize.service"

dpkg-deb --build --root-owner-group "$PKG" "$PROJ/dist/system-manager_1.0.0_amd64.deb" >/dev/null \
  && ok ".deb package built" || bad ".deb package built"
DEB_LIST="$(dpkg-deb --contents "$PROJ/dist/system-manager_1.0.0_amd64.deb")"
echo "$DEB_LIST" | grep -q "./usr/bin/system-manager" \
  && ok ".deb contains /usr/bin/system-manager" || bad ".deb contents"

echo "=== SUMMARY ==="
echo "PASS: $PASS | FAIL: $FAIL"
[ "$FAIL" -eq 0 ]
