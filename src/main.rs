use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use gtk::{
    Application, ApplicationWindow, Box as GtkBox, Button, CellRendererText, CellRendererToggle,
    ComboBoxText, CssProvider, Dialog, DialogFlags, Entry, Frame, Grid, Label, ListStore,
    Orientation, PolicyType, ProgressBar, ResponseType, ScrolledWindow, Spinner, Stack,
    StackSwitcher, StackTransitionType, TextView, TreeView, TreeViewColumn, WrapMode,
};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_VISIBLE_ROWS: usize = 500;
const MAX_GLOBAL_RESULTS: usize = 300;
const SKIP_DIRS: [&str; 13] = [
    ".git", "node_modules", "target", ".dart_tool", ".next",
    ".cache", "snap", ".cargo", ".rustup", ".gradle",
    "proc", "sys", "dev",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Uz,
    En,
}

impl Lang {
    fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("en") {
            Self::En
        } else {
            Self::Uz
        }
    }

    fn code(self) -> &'static str {
        match self {
            Self::Uz => "uz",
            Self::En => "en",
        }
    }

    fn tr(self, uz: &'static str, en: &'static str) -> &'static str {
        match self {
            Self::Uz => uz,
            Self::En => en,
        }
    }
}

fn categories(lang: Lang) -> [(&'static str, &'static str); 9] {
    [
        ("Documents", lang.tr("Hujjatlar", "Documents")),
        ("Images", lang.tr("Rasmlar", "Images")),
        ("Videos", lang.tr("Videolar", "Videos")),
        ("Audio", lang.tr("Musiqa va audio", "Audio")),
        ("Archives", lang.tr("Arxivlar (zip)", "Archives")),
        ("Installers", lang.tr("O'rnatuvchilar", "Installers")),
        ("Code", lang.tr("Dastur fayllari", "Code")),
        ("Other", lang.tr("Boshqa fayllar", "Other")),
        ("_Quarantine", lang.tr("Ehtiyot quti", "Quarantine")),
    ]
}

#[derive(Clone)]
struct AppConfig {
    language: Lang,
    downloads_dir: PathBuf,
    workspace_dir: PathBuf,
    projects_dir: PathBuf,
    backups_dir: PathBuf,
    secrets_dir: PathBuf,
}

fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn config_path() -> PathBuf {
    home_dir().join(".config/system-manager/config.toml")
}

fn expand_tilde(val: &str, home: &Path) -> PathBuf {
    if val == "~" {
        home.to_path_buf()
    } else if let Some(rest) = val.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(val)
    }
}

fn load_config() -> AppConfig {
    let home = home_dir();
    let mut cfg = AppConfig {
        language: Lang::Uz,
        downloads_dir: home.join("Downloads"),
        workspace_dir: home.clone(),
        projects_dir: home.join("Projects"),
        backups_dir: home.join("Backups"),
        secrets_dir: home.join(".local/share/system-manager/secrets"),
    };

    let path = config_path();
    if let Ok(text) = fs::read_to_string(&path) {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim();
                let val = v.trim().trim_matches('"').trim_matches('\'');
                match key {
                    "language" => cfg.language = Lang::from_str(val),
                    "downloads_dir" if !val.is_empty() => cfg.downloads_dir = expand_tilde(val, &home),
                    "workspace_dir" if !val.is_empty() => cfg.workspace_dir = expand_tilde(val, &home),
                    "projects_dir" if !val.is_empty() => cfg.projects_dir = expand_tilde(val, &home),
                    "backups_dir" if !val.is_empty() => cfg.backups_dir = expand_tilde(val, &home),
                    "secrets_dir" if !val.is_empty() => cfg.secrets_dir = expand_tilde(val, &home),
                    _ => {}
                }
            }
        }
    } else {
        save_config(&cfg);
    }
    cfg
}

fn collapse_tilde(path: &Path, home: &Path) -> String {
    if path == home {
        "~".to_string()
    } else if let Ok(rest) = path.strip_prefix(home) {
        format!("~/{}", rest.display())
    } else {
        path.display().to_string()
    }
}

fn save_config(cfg: &AppConfig) {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let home = home_dir();
    let content = format!(
        "# System Manager configuration\nlanguage = \"{}\"\ndownloads_dir = \"{}\"\nworkspace_dir = \"{}\"\nprojects_dir = \"{}\"\nbackups_dir = \"{}\"\nsecrets_dir = \"{}\"\n",
        cfg.language.code(),
        collapse_tilde(&cfg.downloads_dir, &home),
        collapse_tilde(&cfg.workspace_dir, &home),
        collapse_tilde(&cfg.projects_dir, &home),
        collapse_tilde(&cfg.backups_dir, &home),
        collapse_tilde(&cfg.secrets_dir, &home),
    );
    let _ = fs::write(path, content);
}

fn find_script(name: &str) -> String {
    let user_bin = home_dir().join(".local/bin").join(name);
    if user_bin.is_file() {
        return user_bin.to_string_lossy().to_string();
    }
    let sys_bin = Path::new("/usr/bin").join(name);
    if sys_bin.is_file() {
        return sys_bin.to_string_lossy().to_string();
    }
    name.to_string()
}

#[derive(Clone)]
struct FileItem {
    name: String,
    name_lower: String,
    ext: String,
    size: u64,
    size_label: String,
    mtime: u64,
    mtime_label: String,
    path: String,
}

fn run_cmd(prog: &str, args: &[&str]) -> String {
    match Command::new(prog).args(args).output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            if stdout.trim().is_empty() && !stderr.trim().is_empty() {
                stderr.trim().to_string()
            } else if !stdout.trim().is_empty() && !stderr.trim().is_empty() {
                format!("{}\n{}", stdout.trim(), stderr.trim())
            } else {
                stdout.trim().to_string()
            }
        }
        Err(e) => format!("Error ({}): {}", prog, e),
    }
}

fn set_tv_text(tv: &TextView, text: &str) {
    if let Some(buf) = tv.buffer() {
        buf.set_text(text);
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

fn format_mtime(st: SystemTime) -> (u64, String) {
    let secs = st.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let days = secs / 86400;
    let rem = secs % 86400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let z = days as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (secs, format!("{:04}-{:02}-{:02} {:02}:{:02}", year, m, d, hour, min))
}

fn file_ext_lower(name: &str) -> String {
    match name.rfind('.') {
        Some(idx) if idx > 0 && idx + 1 < name.len() => name[idx..].to_lowercase(),
        _ => String::new(),
    }
}

fn unique_dest(dest_dir: &Path, filename: &str) -> PathBuf {
    let candidate = dest_dir.join(filename);
    if !candidate.exists() && !candidate.is_symlink() {
        return candidate;
    }
    let (stem, ext) = match filename.rfind('.') {
        Some(idx) if idx > 0 => (&filename[..idx], &filename[idx..]),
        _ => (filename, ""),
    };
    let mut i = 1u32;
    loop {
        let c = dest_dir.join(format!("{}_{}{}", stem, i, ext));
        if !c.exists() && !c.is_symlink() {
            return c;
        }
        i += 1;
    }
}

fn is_safe_to_delete(path: &Path, allowed_root: &Path) -> bool {
    if path.as_os_str().is_empty() || path == Path::new("/") {
        return false;
    }
    let home = home_dir();
    if path == home {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    let Ok(canon_path) = fs::canonicalize(path) else {
        return false;
    };
    let Ok(canon_root) = fs::canonicalize(allowed_root) else {
        return false;
    };
    canon_path.starts_with(&canon_root) && canon_path != canon_root
}

fn safe_move_file(src: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(dest_dir).map_err(|e| format!("{}", e))?;
    let fname = src
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .ok_or_else(|| "Invalid filename".to_string())?;
    for _ in 0..100 {
        let dest = unique_dest(dest_dir, &fname);
        if fs::hard_link(src, &dest).is_ok() {
            fs::remove_file(src).map_err(|e| format!("{}", e))?;
            return Ok(dest);
        }
        if dest.exists() {
            continue;
        }
        let tmp = dest.with_file_name(format!(".{}.sm_tmp", fname));
        if let Err(e) = fs::copy(src, &tmp) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("{}", e));
        }
        if let Ok(f) = File::open(&tmp) {
            let _ = f.sync_all();
        }
        if let Err(e) = fs::rename(&tmp, &dest) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("{}", e));
        }
        fs::remove_file(src).map_err(|e| format!("{}", e))?;
        return Ok(dest);
    }
    Err("Could not allocate unique destination filename".to_string())
}

fn attach_pointer_cursor(widget: &impl IsA<gtk::Widget>) {
    widget.add_events(gdk::EventMask::ENTER_NOTIFY_MASK | gdk::EventMask::LEAVE_NOTIFY_MASK);
    widget.connect_enter_notify_event(|w, _| {
        if let Some(win) = w.window() {
            if let Some(display) = gdk::Display::default() {
                if let Some(cursor) = gdk::Cursor::from_name(&display, "pointer") {
                    win.set_cursor(Some(&cursor));
                }
            }
        }
        glib::Propagation::Proceed
    });
    widget.connect_leave_notify_event(|w, _| {
        if let Some(win) = w.window() {
            win.set_cursor(None);
        }
        glib::Propagation::Proceed
    });
}

fn make_button(label: &str, style: &str) -> Button {
    let btn = Button::with_label(label);
    btn.style_context().add_class(style);
    attach_pointer_cursor(&btn);
    btn
}

fn run_async_with_spinner<T, W, C>(
    spinner: &Spinner,
    busy_label: &Label,
    busy_text: &str,
    work: W,
    on_done: C,
) where
    T: Send + 'static,
    W: FnOnce() -> T + Send + 'static,
    C: FnOnce(T) + 'static,
{
    spinner.start();
    spinner.set_visible(true);
    busy_label.set_text(busy_text);
    busy_label.set_visible(true);

    let (tx, rx) = mpsc::channel::<T>();
    let started = Instant::now();
    thread::spawn(move || {
        let result = work();
        let elapsed = started.elapsed();
        if elapsed < Duration::from_millis(80) {
            thread::sleep(Duration::from_millis(80) - elapsed);
        }
        let _ = tx.send(result);
    });

    let sp = spinner.clone();
    let lbl = busy_label.clone();
    let mut callback = Some(on_done);
    glib::timeout_add_local(Duration::from_millis(24), move || match rx.try_recv() {
        Ok(val) => {
            sp.stop();
            sp.set_visible(false);
            lbl.set_visible(false);
            if let Some(cb) = callback.take() {
                cb(val);
            }
            glib::ControlFlow::Break
        }
        Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
        Err(mpsc::TryRecvError::Disconnected) => {
            sp.stop();
            sp.set_visible(false);
            lbl.set_visible(false);
            glib::ControlFlow::Break
        }
    });
}

fn animate_progress(bar: &ProgressBar, target: f64, label: String) {
    let start = bar.fraction();
    let steps = 16u32;
    let current = Rc::new(Cell::new(0u32));
    let b = bar.clone();
    let cur = current.clone();
    bar.set_text(Some(&label));
    glib::timeout_add_local(Duration::from_millis(16), move || {
        let step = cur.get() + 1;
        cur.set(step);
        let t = (step as f64) / (steps as f64);
        let eased = 1.0 - (1.0 - t).powi(3);
        let val = start + (target - start) * eased;
        b.set_fraction(val.clamp(0.0, 1.0));
        if step >= steps {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

#[derive(Clone)]
struct DiskInfo {
    total: String,
    used: String,
    avail: String,
    pct: f64,
    pct_num: f64,
    pct_label: String,
}

fn parse_disk_line(line: &str, lang: Lang) -> DiskInfo {
    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() >= 4 {
        let pct_num = cols[3].trim_end_matches('%').parse::<f64>().unwrap_or(0.0);
        return DiskInfo {
            total: cols[0].to_string(),
            used: cols[1].to_string(),
            avail: cols[2].to_string(),
            pct: (pct_num / 100.0).clamp(0.0, 1.0),
            pct_num,
            pct_label: format!("{} {}", cols[3], lang.tr("band", "used")),
        };
    }
    DiskInfo {
        total: "?".into(),
        used: "?".into(),
        avail: "?".into(),
        pct: 0.0,
        pct_num: 0.0,
        pct_label: "?".into(),
    }
}

fn read_both_disks(ws_path: &Path, lang: Lang) -> (DiskInfo, DiskInfo) {
    let ws_str = if ws_path.exists() {
        ws_path.to_string_lossy().to_string()
    } else {
        "/".to_string()
    };
    let out = run_cmd("df", &["-h", "--output=size,used,avail,pcent", "/", &ws_str]);
    let mut lines = out.lines().skip(1);
    let root = lines
        .next()
        .map(|l| parse_disk_line(l, lang))
        .unwrap_or_else(|| parse_disk_line("", lang));
    let ws = lines
        .next()
        .map(|l| parse_disk_line(l, lang))
        .unwrap_or_else(|| root.clone());
    (root, ws)
}

fn disk_hint(pct: f64, lang: Lang) -> &'static str {
    if pct < 60.0 {
        lang.tr("Joy yetarli — hammasi yaxshi", "Plenty of free space")
    } else if pct < 80.0 {
        lang.tr("O'rtacha to'lgan", "Moderately used")
    } else {
        lang.tr("Joy kamaygan — tozalash tavsiya etiladi", "Low space — cleanup recommended")
    }
}

fn is_auto_organizer_active() -> bool {
    let out = run_cmd(
        "systemctl",
        &["--user", "is-active", "auto-organize.path", "auto-organize.timer"],
    );
    out.lines().any(|l| l.trim() == "active")
}

fn is_boot_fix_applied(ws_path: &Path) -> bool {
    let ws_str = ws_path.to_string_lossy();
    if let Ok(content) = fs::read_to_string("/etc/fstab") {
        for line in content.lines() {
            let t = line.trim();
            if t.starts_with('#') || t.is_empty() {
                continue;
            }
            if t.contains(ws_str.as_ref()) {
                return t.split_whitespace().last() == Some("0");
            }
        }
    }
    true
}

fn count_files_in(downloads_dir: &Path, subdir: &str) -> usize {
    let path = downloads_dir.join(subdir);
    fs::read_dir(path)
        .map(|it| it.filter_map(Result::ok).filter(|e| e.path().is_file()).count())
        .unwrap_or(0)
}

fn list_files_in(dir: &Path) -> Vec<FileItem> {
    let mut items: Vec<FileItem> = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.filter_map(Result::ok) {
            let path = entry.path();
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    let name_lower = name.to_lowercase();
                    let ext = file_ext_lower(&name);
                    let size = meta.len();
                    let size_label = format_bytes(size);
                    let (mtime, mtime_label) = meta
                        .modified()
                        .map(format_mtime)
                        .unwrap_or_else(|_| (0, "-".to_string()));
                    let full = path.to_string_lossy().to_string();
                    items.push(FileItem {
                        name,
                        name_lower,
                        ext,
                        size,
                        size_label,
                        mtime,
                        mtime_label,
                        path: full,
                    });
                }
            }
        }
    }
    items.sort_by(|a, b| a.name_lower.cmp(&b.name_lower));
    items
}

fn recent_organizer_log(lang: Lang) -> String {
    let log_path = home_dir().join(".local/share/auto_organize.log");
    let mut fh = match File::open(log_path) {
        Ok(f) => f,
        Err(_) => return lang.tr("Hali yozuvlar yo'q.", "No entries yet.").to_string(),
    };
    let len = fh.seek(SeekFrom::End(0)).unwrap_or(0);
    let start_pos = len.saturating_sub(8192);
    if fh.seek(SeekFrom::Start(start_pos)).is_err() {
        return lang.tr("Hali yozuvlar yo'q.", "No entries yet.").to_string();
    }
    let mut buf = Vec::with_capacity((len - start_pos) as usize);
    if fh.read_to_end(&mut buf).is_err() {
        return lang.tr("Hali yozuvlar yo'q.", "No entries yet.").to_string();
    }
    let content = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        lang.tr("Hali hech qanday amal bajarilmagan.", "No actions recorded yet.").to_string()
    } else {
        let s = lines.len().saturating_sub(6);
        lines[s..].join("\n")
    }
}

fn make_text_view(text: &str) -> (ScrolledWindow, TextView) {
    let tv = TextView::new();
    tv.set_editable(false);
    tv.set_cursor_visible(false);
    tv.set_wrap_mode(WrapMode::WordChar);
    tv.set_left_margin(12);
    tv.set_right_margin(12);
    tv.set_top_margin(10);
    tv.set_bottom_margin(10);
    set_tv_text(&tv, text);

    let sc = ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    sc.set_policy(PolicyType::Automatic, PolicyType::Automatic);
    sc.set_vexpand(true);
    sc.style_context().add_class("code-frame");
    sc.add(&tv);
    (sc, tv)
}

fn make_spinner_row() -> (GtkBox, Spinner, Label) {
    let row = GtkBox::new(Orientation::Horizontal, 6);
    row.set_valign(gtk::Align::Center);
    let sp = Spinner::new();
    sp.set_size_request(16, 16);
    sp.set_no_show_all(true);
    sp.set_visible(false);
    let lbl = Label::new(None);
    lbl.set_no_show_all(true);
    lbl.set_visible(false);
    lbl.style_context().add_class("busy-label");
    row.pack_start(&sp, false, false, 0);
    row.pack_start(&lbl, false, false, 0);
    (row, sp, lbl)
}

fn make_stat_card(title: &str, subtitle: &str, hint: &str) -> (Frame, Label, Label, ProgressBar) {
    let frame = Frame::new(None);
    frame.style_context().add_class("card");

    let vbox = GtkBox::new(Orientation::Vertical, 6);
    vbox.set_margin_top(14);
    vbox.set_margin_bottom(14);
    vbox.set_margin_start(16);
    vbox.set_margin_end(16);

    let t = Label::new(Some(title));
    t.set_halign(gtk::Align::Start);
    t.style_context().add_class("card-title");

    let sub = Label::new(Some(subtitle));
    sub.set_halign(gtk::Align::Start);
    sub.style_context().add_class("card-sub");

    let bar = ProgressBar::new();
    bar.set_fraction(0.0);
    bar.set_show_text(true);

    let h = Label::new(Some(hint));
    h.set_halign(gtk::Align::Start);
    h.style_context().add_class("hint-ok");

    vbox.pack_start(&t, false, false, 0);
    vbox.pack_start(&sub, false, false, 0);
    vbox.pack_start(&bar, false, false, 4);
    vbox.pack_start(&h, false, false, 0);
    frame.add(&vbox);
    (frame, sub, h, bar)
}

fn make_status_line(name: &str, desc: &str, value: &str, ok: bool) -> (GtkBox, Label) {
    let row = GtkBox::new(Orientation::Horizontal, 10);
    let text_col = GtkBox::new(Orientation::Vertical, 1);
    text_col.set_hexpand(true);

    let k = Label::new(Some(name));
    k.set_halign(gtk::Align::Start);
    k.style_context().add_class("status-key");

    let d = Label::new(Some(desc));
    d.set_halign(gtk::Align::Start);
    d.style_context().add_class("status-desc");

    text_col.pack_start(&k, false, false, 0);
    text_col.pack_start(&d, false, false, 0);

    let v = Label::new(Some(value));
    v.set_halign(gtk::Align::End);
    v.set_valign(gtk::Align::Center);
    v.style_context().add_class(if ok { "badge-ok" } else { "badge-warn" });

    row.pack_start(&text_col, true, true, 0);
    row.pack_start(&v, false, false, 0);
    (row, v)
}

fn disk_sub_text(d: &DiskInfo, lang: Lang) -> String {
    format!(
        "{}: {}  ·  {}: {}  ·  {}: {}",
        lang.tr("Band", "Used"),
        d.used,
        lang.tr("Bo'sh", "Free"),
        d.avail,
        lang.tr("Jami", "Total"),
        d.total
    )
}

fn build_overview_tab(cfg: &AppConfig) -> GtkBox {
    let lang = cfg.language;
    let root = GtkBox::new(Orientation::Vertical, 14);
    root.set_margin_top(16);
    root.set_margin_bottom(16);
    root.set_margin_start(18);
    root.set_margin_end(18);

    let disks_row = GtkBox::new(Orientation::Horizontal, 14);
    disks_row.set_homogeneous(true);

    let (d_root, d_ws) = read_both_disks(&cfg.workspace_dir, lang);
    let (card_root, sub_root, hint_root, bar_root) = make_stat_card(
        lang.tr("Asosiy disk (tizim)", "System disk (/)"),
        &disk_sub_text(&d_root, lang),
        disk_hint(d_root.pct_num, lang),
    );
    animate_progress(&bar_root, d_root.pct, d_root.pct_label);

    let (card_ws, sub_ws, hint_ws, bar_ws) = make_stat_card(
        lang.tr("Fayllar va loyihalar diski", "Workspace & files disk"),
        &disk_sub_text(&d_ws, lang),
        disk_hint(d_ws.pct_num, lang),
    );
    animate_progress(&bar_ws, d_ws.pct, d_ws.pct_label);

    disks_row.pack_start(&card_root, true, true, 0);
    disks_row.pack_start(&card_ws, true, true, 0);
    root.pack_start(&disks_row, false, false, 0);

    let status_frame = Frame::new(None);
    status_frame.style_context().add_class("card");
    let status_box = GtkBox::new(Orientation::Vertical, 12);
    status_box.set_margin_top(14);
    status_box.set_margin_bottom(14);
    status_box.set_margin_start(16);
    status_box.set_margin_end(16);

    let sec_title = Label::new(Some(lang.tr("Kompyuteringiz holati", "System health")));
    sec_title.set_halign(gtk::Align::Start);
    sec_title.style_context().add_class("card-title");
    status_box.pack_start(&sec_title, false, false, 0);

    let org_ok = is_auto_organizer_active();
    let boot_ok = is_boot_fix_applied(&cfg.workspace_dir);
    let git_ok = home_dir().join(".config/git/ignore").exists();
    let bkp_ok = cfg.backups_dir.exists();
    let cfg_ok = config_path().exists();

    let (r1, v_org) = make_status_line(
        lang.tr("Yuklamalar avtomatik tartiblanadi", "Downloads auto-organizer"),
        lang.tr(
            "Yangi yuklab olingan fayllar o'z papkasiga o'zi tushadi",
            "New downloads are sorted into folders automatically",
        ),
        if org_ok { lang.tr("Ishlayapti", "Active") } else { lang.tr("O'chirilgan", "Inactive") },
        org_ok,
    );
    let (r2, v_boot) = make_status_line(
        lang.tr("Kompyuter yoqilganda xatolarsiz ochiladi", "Clean boot configuration"),
        lang.tr("Oldingi fsck / Ctrl+D muammosi holati", "Boot-time filesystem check status"),
        if boot_ok { lang.tr("Sozlangan", "OK") } else { lang.tr("Tekshirish kerak", "Check") },
        boot_ok,
    );
    let (r3, _) = make_status_line(
        lang.tr("Maxfiy fayllarni internetdan himoyalash", "Global Git secrets protection"),
        lang.tr(
            "Parol va .env fayllar tasodifan GitHub'ga chiqib ketmaydi",
            "Blocks .env, keys, and credentials from accidental commits",
        ),
        if git_ok { lang.tr("Yoqilgan", "Enabled") } else { lang.tr("Yo'q", "Off") },
        git_ok,
    );
    let (r4, _) = make_status_line(
        lang.tr("Zaxira nusxa joyi tayyor", "Backup directory"),
        &cfg.backups_dir.display().to_string(),
        if bkp_ok { lang.tr("Tayyor", "Ready") } else { lang.tr("Yo'q", "Missing") },
        bkp_ok,
    );
    let (r5, _) = make_status_line(
        lang.tr("Umumiy sozlama fayli", "Universal config file"),
        "~/.config/system-manager/config.toml",
        if cfg_ok { lang.tr("Faol", "Active") } else { lang.tr("Standart", "Default") },
        cfg_ok,
    );

    for r in [r1, r2, r3, r4, r5] {
        status_box.pack_start(&r, false, false, 0);
    }
    status_frame.add(&status_box);
    root.pack_start(&status_frame, false, false, 0);

    let action_row = GtkBox::new(Orientation::Horizontal, 10);
    let btn_refresh = make_button(lang.tr("Qayta tekshirish", "Refresh"), "btn-accent");
    let (sp_row, sp, busy_lbl) = make_spinner_row();
    action_row.pack_start(&btn_refresh, false, false, 0);
    action_row.pack_start(&sp_row, false, false, 0);
    root.pack_start(&action_row, false, false, 0);

    let ws_clone = cfg.workspace_dir.clone();
    btn_refresh.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let btn_c = btn.clone();
        let ws_bg = ws_clone.clone();
        let (sr, hr, br) = (sub_root.clone(), hint_root.clone(), bar_root.clone());
        let (sw, hw, bw) = (sub_ws.clone(), hint_ws.clone(), bar_ws.clone());
        let (vo, vb) = (v_org.clone(), v_boot.clone());
        run_async_with_spinner(
            &sp,
            &busy_lbl,
            lang.tr("Tekshirilmoqda…", "Refreshing…"),
            move || {
                let (dr, dw) = read_both_disks(&ws_bg, lang);
                (dr, dw, is_auto_organizer_active(), is_boot_fix_applied(&ws_bg))
            },
            move |(dr, dw, ok_org, ok_boot)| {
                sr.set_text(&disk_sub_text(&dr, lang));
                hr.set_text(disk_hint(dr.pct_num, lang));
                animate_progress(&br, dr.pct, dr.pct_label);

                sw.set_text(&disk_sub_text(&dw, lang));
                hw.set_text(disk_hint(dw.pct_num, lang));
                animate_progress(&bw, dw.pct, dw.pct_label);

                vo.set_text(if ok_org { lang.tr("Ishlayapti", "Active") } else { lang.tr("O'chirilgan", "Inactive") });
                vb.set_text(if ok_boot { lang.tr("Sozlangan", "OK") } else { lang.tr("Tekshirish kerak", "Check") });
                btn_c.set_sensitive(true);
            },
        );
    });

    root
}

fn get_checked_items(store: &ListStore) -> Vec<(String, String, u64)> {
    let mut selected = Vec::new();
    if let Some(iter) = store.iter_first() {
        loop {
            let checked = store.value(&iter, 0).get::<bool>().unwrap_or(false);
            if checked {
                let name = store.value(&iter, 1).get::<String>().unwrap_or_default();
                let path = store.value(&iter, 5).get::<String>().unwrap_or_default();
                let size = store.value(&iter, 6).get::<u64>().unwrap_or(0);
                selected.push((name, path, size));
            }
            if !store.iter_next(&iter) {
                break;
            }
        }
    }
    selected
}

fn update_selection_label(store: &ListStore, lbl: &Label, total_count: usize, shown_count: usize, lang: Lang) {
    let sel = get_checked_items(store);
    let sel_bytes: u64 = sel.iter().map(|(_, _, s)| *s).sum();
    if !sel.is_empty() {
        lbl.set_text(&format!(
            "{}: {} ({})  ·  {} / {}",
            lang.tr("Tanlangan", "Selected"),
            sel.len(),
            format_bytes(sel_bytes),
            shown_count,
            total_count
        ));
    } else if shown_count < total_count {
        lbl.set_text(&format!(
            "{}: {} / {}",
            lang.tr("Ko'rsatilmoqda", "Showing"),
            shown_count,
            total_count
        ));
    } else {
        lbl.set_text(&format!("{}: {} {}", lang.tr("Jami", "Total"), total_count, lang.tr("ta fayl", "files")));
    }
}

fn show_info_message(parent: &ApplicationWindow, text: &str, lang: Lang) {
    let dlg = Dialog::with_buttons(
        Some(lang.tr("Ma'lumot", "Notice")),
        Some(parent),
        DialogFlags::MODAL | DialogFlags::DESTROY_WITH_PARENT,
        &[("OK", ResponseType::Ok)],
    );
    let lbl = Label::new(Some(text));
    lbl.set_margin_top(16);
    lbl.set_margin_bottom(16);
    lbl.set_margin_start(20);
    lbl.set_margin_end(20);
    lbl.set_line_wrap(true);
    dlg.content_area().add(&lbl);
    dlg.show_all();
    dlg.run();
    dlg.close();
}

fn build_organizer_tab(parent_win: &ApplicationWindow, cfg: &AppConfig) -> GtkBox {
    let lang = cfg.language;
    let dl_dir = cfg.downloads_dir.clone();
    let cats = categories(lang);
    let outer = GtkBox::new(Orientation::Vertical, 0);

    let inner_stack = Stack::new();
    inner_stack.set_transition_type(StackTransitionType::Crossfade);
    inner_stack.set_transition_duration(160);

    let grid_view = GtkBox::new(Orientation::Vertical, 12);
    grid_view.set_margin_top(16);
    grid_view.set_margin_bottom(16);
    grid_view.set_margin_start(18);
    grid_view.set_margin_end(18);

    let info = Label::new(Some(lang.tr(
        "Istalgan kartochkani bosing — fayllar shu dasturning ichida ochiladi.",
        "Click any folder card to browse, filter, rename, move, or safely delete files inside the app.",
    )));
    info.set_halign(gtk::Align::Start);
    info.style_context().add_class("muted-text");
    grid_view.pack_start(&info, false, false, 0);

    let grid = Grid::new();
    grid.set_row_spacing(10);
    grid.set_column_spacing(10);
    grid.set_column_homogeneous(true);

    let current_dir: Rc<RefCell<PathBuf>> = Rc::new(RefCell::new(dl_dir.clone()));
    let current_uz: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let all_items: Rc<RefCell<Vec<FileItem>>> = Rc::new(RefCell::new(Vec::new()));
    let filter_gen = Arc::new(AtomicU64::new(0));
    let debounce_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let shown_count: Rc<Cell<usize>> = Rc::new(Cell::new(0));

    let browser_view = GtkBox::new(Orientation::Vertical, 10);
    browser_view.set_margin_top(14);
    browser_view.set_margin_bottom(14);
    browser_view.set_margin_start(18);
    browser_view.set_margin_end(18);

    let nav_row = GtkBox::new(Orientation::Horizontal, 8);
    let btn_back = make_button(lang.tr("← Orqaga", "← Back"), "btn-flat");
    let folder_title = Label::new(Some(lang.tr("Papka", "Folder")));
    folder_title.set_halign(gtk::Align::Start);
    folder_title.set_hexpand(true);
    folder_title.style_context().add_class("card-title");
    let (b_sp_row, b_sp, b_busy) = make_spinner_row();
    nav_row.pack_start(&btn_back, false, false, 0);
    nav_row.pack_start(&folder_title, true, true, 6);
    nav_row.pack_start(&b_sp_row, false, false, 4);
    browser_view.pack_start(&nav_row, false, false, 0);

    let filter_row = GtkBox::new(Orientation::Horizontal, 8);
    let filter_entry = Entry::new();
    filter_entry.set_placeholder_text(Some(lang.tr("Fayl nomi bo'yicha qidirish…", "Filter by filename…")));
    filter_entry.set_hexpand(true);

    let ext_combo = ComboBoxText::new();
    ext_combo.append(Some(""), lang.tr("Barcha turlar", "All types"));
    ext_combo.set_active(Some(0));

    let sort_combo = ComboBoxText::new();
    sort_combo.append(Some("name_asc"), lang.tr("Nom (A → Z)", "Name (A → Z)"));
    sort_combo.append(Some("name_desc"), lang.tr("Nom (Z → A)", "Name (Z → A)"));
    sort_combo.append(Some("size_desc"), lang.tr("Hajm (katta → kichik)", "Size (largest)"));
    sort_combo.append(Some("size_asc"), lang.tr("Hajm (kichik → katta)", "Size (smallest)"));
    sort_combo.append(Some("date_desc"), lang.tr("Sana (yangi → eski)", "Date (newest)"));
    sort_combo.append(Some("date_asc"), lang.tr("Sana (eski → yangi)", "Date (oldest)"));
    sort_combo.set_active(Some(0));

    let btn_sel_all = make_button(lang.tr("Hammasini tanlash", "Select all"), "btn-flat");

    filter_row.pack_start(&filter_entry, true, true, 0);
    filter_row.pack_start(&ext_combo, false, false, 0);
    filter_row.pack_start(&sort_combo, false, false, 0);
    filter_row.pack_start(&btn_sel_all, false, false, 0);
    browser_view.pack_start(&filter_row, false, false, 0);

    let store = ListStore::new(&[
        bool::static_type(),
        String::static_type(),
        String::static_type(),
        String::static_type(),
        String::static_type(),
        String::static_type(),
        u64::static_type(),
    ]);
    let tree = TreeView::with_model(&store);
    tree.set_headers_visible(true);
    tree.style_context().add_class("file-list");

    let col_chk = TreeViewColumn::new();
    col_chk.set_title("✓");
    col_chk.set_min_width(38);
    let r_chk = CellRendererToggle::new();
    r_chk.set_activatable(true);
    TreeViewColumnExt::pack_start(&col_chk, &r_chk, false);
    TreeViewColumnExt::add_attribute(&col_chk, &r_chk, "active", 0);
    tree.append_column(&col_chk);

    let col_name = TreeViewColumn::new();
    col_name.set_title(lang.tr("Fayl nomi", "File name"));
    col_name.set_expand(true);
    col_name.set_resizable(true);
    let r_name = CellRendererText::new();
    TreeViewColumnExt::pack_start(&col_name, &r_name, true);
    TreeViewColumnExt::add_attribute(&col_name, &r_name, "text", 1);
    tree.append_column(&col_name);

    let col_ext = TreeViewColumn::new();
    col_ext.set_title(lang.tr("Turi", "Type"));
    col_ext.set_min_width(70);
    let r_ext = CellRendererText::new();
    TreeViewColumnExt::pack_start(&col_ext, &r_ext, false);
    TreeViewColumnExt::add_attribute(&col_ext, &r_ext, "text", 2);
    tree.append_column(&col_ext);

    let col_size = TreeViewColumn::new();
    col_size.set_title(lang.tr("Hajmi", "Size"));
    col_size.set_min_width(88);
    let r_size = CellRendererText::new();
    TreeViewColumnExt::pack_start(&col_size, &r_size, false);
    TreeViewColumnExt::add_attribute(&col_size, &r_size, "text", 3);
    tree.append_column(&col_size);

    let col_date = TreeViewColumn::new();
    col_date.set_title(lang.tr("O'zgartirilgan", "Modified"));
    col_date.set_min_width(132);
    let r_date = CellRendererText::new();
    TreeViewColumnExt::pack_start(&col_date, &r_date, false);
    TreeViewColumnExt::add_attribute(&col_date, &r_date, "text", 4);
    tree.append_column(&col_date);

    let list_sc = ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    list_sc.set_policy(PolicyType::Automatic, PolicyType::Automatic);
    list_sc.set_vexpand(true);
    list_sc.style_context().add_class("code-frame");
    list_sc.add(&tree);
    browser_view.pack_start(&list_sc, true, true, 0);

    let action_row = GtkBox::new(Orientation::Horizontal, 8);
    let btn_open_file = make_button(lang.tr("Ochish", "Open"), "btn-accent");
    let btn_rename = make_button(lang.tr("Nomini o'zgartirish", "Rename"), "btn-flat");
    let btn_move = make_button(lang.tr("Ko'chirish", "Move"), "btn-flat");
    let btn_delete = make_button(lang.tr("O'chirish", "Delete"), "btn-danger");
    let btn_copy_path = make_button(lang.tr("Yo'lni nusxalash", "Copy path"), "btn-flat");
    let btn_term = make_button("Terminal", "btn-flat");

    let status_lbl = Label::new(Some(""));
    status_lbl.set_halign(gtk::Align::End);
    status_lbl.set_hexpand(true);
    status_lbl.style_context().add_class("muted-text");

    action_row.pack_start(&btn_open_file, false, false, 0);
    action_row.pack_start(&btn_rename, false, false, 0);
    action_row.pack_start(&btn_move, false, false, 0);
    action_row.pack_start(&btn_delete, false, false, 0);
    action_row.pack_start(&btn_copy_path, false, false, 0);
    action_row.pack_start(&btn_term, false, false, 0);
    action_row.pack_start(&status_lbl, true, true, 0);
    browser_view.pack_start(&action_row, false, false, 0);

    let apply_filter_async: Rc<dyn Fn()> = {
        let (ai, fe, ec, sc, st, sl, sh, fg, sp, bl) = (
            all_items.clone(), filter_entry.clone(), ext_combo.clone(), sort_combo.clone(),
            store.clone(), status_lbl.clone(), shown_count.clone(), filter_gen.clone(),
            b_sp.clone(), b_busy.clone(),
        );
        Rc::new(move || {
            let gen = fg.fetch_add(1, Ordering::SeqCst) + 1;
            let query = fe.text().trim().to_lowercase();
            let ext_filter = ec.active_id().map(|s| s.to_string()).unwrap_or_default();
            let sort_mode = sc.active_id().map(|s| s.to_string()).unwrap_or_else(|| "name_asc".into());
            let items = ai.borrow().clone();
            let total = items.len();

            sp.start();
            sp.set_visible(true);
            bl.set_text(lang.tr("Filtrlanmoqda…", "Filtering…"));
            bl.set_visible(true);

            let (tx, rx) = mpsc::channel::<Vec<FileItem>>();
            let fg_bg = fg.clone();
            thread::spawn(move || {
                let mut filtered: Vec<FileItem> = items
                    .into_iter()
                    .filter(|it| {
                        (query.is_empty() || it.name_lower.contains(&query))
                            && (ext_filter.is_empty() || it.ext == ext_filter)
                    })
                    .collect();
                if fg_bg.load(Ordering::SeqCst) != gen {
                    return;
                }
                match sort_mode.as_str() {
                    "name_desc" => filtered.sort_by(|a, b| b.name_lower.cmp(&a.name_lower)),
                    "size_desc" => filtered.sort_by(|a, b| b.size.cmp(&a.size)),
                    "size_asc" => filtered.sort_by(|a, b| a.size.cmp(&b.size)),
                    "date_desc" => filtered.sort_by(|a, b| b.mtime.cmp(&a.mtime)),
                    "date_asc" => filtered.sort_by(|a, b| a.mtime.cmp(&b.mtime)),
                    _ => filtered.sort_by(|a, b| a.name_lower.cmp(&b.name_lower)),
                }
                if filtered.len() > MAX_VISIBLE_ROWS {
                    filtered.truncate(MAX_VISIBLE_ROWS);
                }
                let _ = tx.send(filtered);
            });

            let (st_u, sl_u, sh_u, fg_u, sp_u, bl_u) = (st.clone(), sl.clone(), sh.clone(), fg.clone(), sp.clone(), bl.clone());
            glib::timeout_add_local(Duration::from_millis(16), move || {
                if fg_u.load(Ordering::SeqCst) != gen {
                    return glib::ControlFlow::Break;
                }
                match rx.try_recv() {
                    Ok(rows) => {
                        let n = rows.len();
                        st_u.clear();
                        for it in &rows {
                            let ext_disp = if it.ext.is_empty() { "-" } else { &it.ext };
                            st_u.insert_with_values(
                                None,
                                &[(0, &false), (1, &it.name), (2, &ext_disp), (3, &it.size_label), (4, &it.mtime_label), (5, &it.path), (6, &it.size)],
                            );
                        }
                        sh_u.set(n);
                        update_selection_label(&st_u, &sl_u, total, n, lang);
                        sp_u.stop();
                        sp_u.set_visible(false);
                        bl_u.set_visible(false);
                        glib::ControlFlow::Break
                    }
                    Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        sp_u.stop();
                        sp_u.set_visible(false);
                        bl_u.set_visible(false);
                        glib::ControlFlow::Break
                    }
                }
            });
        })
    };

    let (af_d, db_id) = (apply_filter_async.clone(), debounce_id.clone());
    filter_entry.connect_changed(move |_| {
        if let Some(old) = db_id.borrow_mut().take() {
            old.remove();
        }
        let af_run = af_d.clone();
        let db_clear = db_id.clone();
        let id = glib::timeout_add_local(Duration::from_millis(80), move || {
            *db_clear.borrow_mut() = None;
            af_run();
            glib::ControlFlow::Break
        });
        *db_id.borrow_mut() = Some(id);
    });

    let af_ext = apply_filter_async.clone();
    ext_combo.connect_changed(move |_| af_ext());
    let af_sort = apply_filter_async.clone();
    sort_combo.connect_changed(move |_| af_sort());

    let (st_t, sl_t, ai_t, sh_t) = (store.clone(), status_lbl.clone(), all_items.clone(), shown_count.clone());
    r_chk.connect_toggled(move |_, path| {
        if let Some(iter) = st_t.iter(&path) {
            let cur = st_t.value(&iter, 0).get::<bool>().unwrap_or(false);
            st_t.set_value(&iter, 0, &(!cur).to_value());
            update_selection_label(&st_t, &sl_t, ai_t.borrow().len(), sh_t.get(), lang);
        }
    });

    let (st_sa, sl_sa, ai_sa, sh_sa) = (store.clone(), status_lbl.clone(), all_items.clone(), shown_count.clone());
    btn_sel_all.connect_clicked(move |btn| {
        let mut any_unchecked = false;
        if let Some(iter) = st_sa.iter_first() {
            loop {
                if !st_sa.value(&iter, 0).get::<bool>().unwrap_or(false) {
                    any_unchecked = true;
                    break;
                }
                if !st_sa.iter_next(&iter) {
                    break;
                }
            }
        }
        if let Some(iter) = st_sa.iter_first() {
            loop {
                st_sa.set_value(&iter, 0, &any_unchecked.to_value());
                if !st_sa.iter_next(&iter) {
                    break;
                }
            }
        }
        btn.set_label(if any_unchecked {
            lang.tr("Tanlovni bekor qilish", "Deselect all")
        } else {
            lang.tr("Hammasini tanlash", "Select all")
        });
        update_selection_label(&st_sa, &sl_sa, ai_sa.borrow().len(), sh_sa.get(), lang);
    });

    let reload_folder: Rc<dyn Fn(PathBuf, String)> = {
        let (cd, cu, ai, ft, ec, af, sp, bl) = (
            current_dir.clone(), current_uz.clone(), all_items.clone(), folder_title.clone(),
            ext_combo.clone(), apply_filter_async.clone(), b_sp.clone(), b_busy.clone(),
        );
        Rc::new(move |path: PathBuf, uz_name: String| {
            let _ = fs::create_dir_all(&path);
            *cd.borrow_mut() = path.clone();
            *cu.borrow_mut() = uz_name.clone();
            let (ft_c, ai_c, ec_c, af_c) = (ft.clone(), ai.clone(), ec.clone(), af.clone());
            run_async_with_spinner(
                &sp,
                &bl,
                lang.tr("Fayllar o'qilmoqda…", "Loading files…"),
                move || {
                    let files = list_files_in(&path);
                    let mut exts = BTreeSet::new();
                    for f in &files {
                        if !f.ext.is_empty() {
                            exts.insert(f.ext.clone());
                        }
                    }
                    (files, exts)
                },
                move |(files, exts)| {
                    ft_c.set_text(&format!("{} ({})", uz_name, files.len()));
                    ec_c.remove_all();
                    ec_c.append(Some(""), lang.tr("Barcha turlar", "All types"));
                    for e in exts {
                        ec_c.append(Some(&e), &e);
                    }
                    ec_c.set_active(Some(0));
                    *ai_c.borrow_mut() = files;
                    af_c();
                },
            );
        })
    };

    let st_dc = store.clone();
    tree.connect_row_activated(move |_, path, _| {
        if let Some(iter) = st_dc.iter(path) {
            if let Ok(full_path) = st_dc.value(&iter, 5).get::<String>() {
                let _ = Command::new("xdg-open").arg(full_path).spawn();
            }
        }
    });

    let get_targets = {
        let (st_g, tr_g) = (store.clone(), tree.clone());
        move || -> Vec<(String, String, u64)> {
            let checked = get_checked_items(&st_g);
            if !checked.is_empty() {
                return checked;
            }
            if let Some((_, iter)) = tr_g.selection().selected() {
                let name = st_g.value(&iter, 1).get::<String>().unwrap_or_default();
                let path = st_g.value(&iter, 5).get::<String>().unwrap_or_default();
                let size = st_g.value(&iter, 6).get::<u64>().unwrap_or(0);
                return vec![(name, path, size)];
            }
            Vec::new()
        }
    };

    let gt_open = get_targets.clone();
    btn_open_file.connect_clicked(move |_| {
        for (_, path, _) in gt_open() {
            let _ = Command::new("xdg-open").arg(path).spawn();
        }
    });

    let (gt_cp, pw_cp) = (get_targets.clone(), parent_win.clone());
    btn_copy_path.connect_clicked(move |_| {
        let targets = gt_cp();
        if targets.is_empty() {
            return;
        }
        let text = targets.iter().map(|(_, p, _)| p.as_str()).collect::<Vec<_>>().join("\n");
        gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&text);
        show_info_message(
            &pw_cp,
            &format!("{} {}", targets.len(), lang.tr("ta fayl yo'li nusxalandi.", "file path(s) copied.")),
            lang,
        );
    });

    let cd_term = current_dir.clone();
    btn_term.connect_clicked(move |_| {
        let dir = cd_term.borrow().to_string_lossy().to_string();
        let _ = Command::new("x-terminal-emulator")
            .arg("--working-directory")
            .arg(&dir)
            .spawn()
            .or_else(|_| Command::new("gnome-terminal").arg("--working-directory").arg(&dir).spawn());
    });

    let (gt_ren, pw_ren, cd_ren, cu_ren, rf_ren) = (get_targets.clone(), parent_win.clone(), current_dir.clone(), current_uz.clone(), reload_folder.clone());
    btn_rename.connect_clicked(move |_| {
        let targets = gt_ren();
        if targets.len() != 1 {
            show_info_message(&pw_ren, lang.tr("Nomini o'zgartirish uchun bitta faylni tanlang.", "Select a single file to rename."), lang);
            return;
        }
        let (old_name, old_path, _) = &targets[0];
        let dlg = Dialog::with_buttons(
            Some(lang.tr("Nomini o'zgartirish", "Rename file")),
            Some(&pw_ren),
            DialogFlags::MODAL | DialogFlags::DESTROY_WITH_PARENT,
            &[(lang.tr("Bekor qilish", "Cancel"), ResponseType::Cancel), (lang.tr("Saqlash", "Save"), ResponseType::Ok)],
        );
        dlg.set_default_response(ResponseType::Ok);
        let entry = Entry::new();
        entry.set_text(old_name);
        entry.set_activates_default(true);
        entry.set_width_chars(38);
        entry.set_margin_top(14);
        entry.set_margin_bottom(14);
        entry.set_margin_start(16);
        entry.set_margin_end(16);
        dlg.content_area().add(&entry);
        dlg.show_all();
        if dlg.run() == ResponseType::Ok {
            let new_name = entry.text().trim().to_string();
            if !new_name.is_empty() && !new_name.contains('/') && new_name != *old_name {
                let src = PathBuf::from(old_path);
                if let Some(parent) = src.parent() {
                    let dst = parent.join(&new_name);
                    if dst.exists() {
                        show_info_message(&pw_ren, lang.tr("Bunday nomli fayl allaqachon mavjud.", "A file with that name already exists."), lang);
                    } else if let Err(e) = fs::rename(&src, &dst) {
                        show_info_message(&pw_ren, &format!("{}: {}", lang.tr("Xatolik", "Error"), e), lang);
                    } else {
                        rf_ren(cd_ren.borrow().clone(), cu_ren.borrow().clone());
                    }
                }
            }
        }
        dlg.close();
    });

    let (gt_mv, pw_mv, cd_mv, cu_mv, rf_mv, dl_mv) = (get_targets.clone(), parent_win.clone(), current_dir.clone(), current_uz.clone(), reload_folder.clone(), dl_dir.clone());
    btn_move.connect_clicked(move |_| {
        let targets = gt_mv();
        if targets.is_empty() {
            show_info_message(&pw_mv, lang.tr("Ko'chirish uchun kamida bitta faylni tanlang.", "Select at least one file to move."), lang);
            return;
        }
        let dlg = Dialog::with_buttons(
            Some(lang.tr("Boshqa papkaga ko'chirish", "Move to folder")),
            Some(&pw_mv),
            DialogFlags::MODAL | DialogFlags::DESTROY_WITH_PARENT,
            &[(lang.tr("Bekor qilish", "Cancel"), ResponseType::Cancel), (lang.tr("Ko'chirish", "Move"), ResponseType::Ok)],
        );
        let lbl = Label::new(Some(&format!("{} {}", targets.len(), lang.tr("ta faylni qayerga ko'chiramiz?", "file(s) — choose destination:"))));
        lbl.set_halign(gtk::Align::Start);
        lbl.set_margin_top(12);
        lbl.set_margin_start(16);
        lbl.set_margin_end(16);
        let combo = ComboBoxText::new();
        for (dir, label) in categories(lang) {
            combo.append(Some(dir), label);
        }
        combo.set_active(Some(0));
        combo.set_margin_top(8);
        combo.set_margin_bottom(14);
        combo.set_margin_start(16);
        combo.set_margin_end(16);
        dlg.content_area().add(&lbl);
        dlg.content_area().add(&combo);
        dlg.show_all();
        if dlg.run() == ResponseType::Ok {
            if let Some(target_cat) = combo.active_id() {
                let dest_dir = dl_mv.join(target_cat.as_str());
                let mut errors = Vec::new();
                for (name, path, _) in targets {
                    if let Err(e) = safe_move_file(Path::new(&path), &dest_dir) {
                        errors.push(format!("{}: {}", name, e));
                    }
                }
                if !errors.is_empty() {
                    show_info_message(&pw_mv, &errors.join("\n"), lang);
                }
                rf_mv(cd_mv.borrow().clone(), cu_mv.borrow().clone());
            }
        }
        dlg.close();
    });

    let (gt_del, pw_del, cd_del, cu_del, rf_del, dl_del) = (get_targets, parent_win.clone(), current_dir.clone(), current_uz.clone(), reload_folder.clone(), dl_dir.clone());
    btn_delete.connect_clicked(move |_| {
        let targets = gt_del();
        if targets.is_empty() {
            show_info_message(&pw_del, lang.tr("O'chirish uchun kamida bitta faylni tanlang.", "Select at least one file to delete."), lang);
            return;
        }
        let total_bytes: u64 = targets.iter().map(|(_, _, s)| *s).sum();
        let preview_names: String = targets
            .iter()
            .take(10)
            .map(|(n, _, s)| format!("• {} ({})", n, format_bytes(*s)))
            .collect::<Vec<_>>()
            .join("\n");
        let extra = if targets.len() > 10 {
            format!("\n… +{}", targets.len() - 10)
        } else {
            String::new()
        };
        let dlg = Dialog::with_buttons(
            Some(lang.tr("Fayllarni o'chirish", "Delete files")),
            Some(&pw_del),
            DialogFlags::MODAL | DialogFlags::DESTROY_WITH_PARENT,
            &[
                (lang.tr("Bekor qilish", "Cancel"), ResponseType::Cancel),
                (lang.tr("Ehtiyot qutiga", "Move to Quarantine"), ResponseType::Accept),
                (lang.tr("Butunlay o'chirish", "Delete permanently"), ResponseType::Reject),
            ],
        );
        let lbl = Label::new(Some(&format!(
            "{} {} ({})\n\n{}{}\n\n{}",
            targets.len(),
            lang.tr("ta fayl tanlandi", "file(s) selected"),
            format_bytes(total_bytes),
            preview_names,
            extra,
            lang.tr(
                "Ehtiyot qutiga olsangiz, keyinchalik qaytarib olish mumkin.",
                "Moving to Quarantine lets you recover them later."
            )
        )));
        lbl.set_halign(gtk::Align::Start);
        lbl.set_margin_top(14);
        lbl.set_margin_bottom(14);
        lbl.set_margin_start(18);
        lbl.set_margin_end(18);
        dlg.content_area().add(&lbl);
        dlg.show_all();
        let resp = dlg.run();
        dlg.close();

        if resp == ResponseType::Accept {
            let qdir = dl_del.join("_Quarantine");
            for (_, path, _) in targets {
                let p = Path::new(&path);
                if is_safe_to_delete(p, &dl_del) {
                    let _ = safe_move_file(p, &qdir);
                }
            }
            rf_del(cd_del.borrow().clone(), cu_del.borrow().clone());
        } else if resp == ResponseType::Reject {
            for (_, path, _) in targets {
                let p = Path::new(&path);
                if is_safe_to_delete(p, &dl_del) {
                    let _ = fs::remove_file(p);
                }
            }
            rf_del(cd_del.borrow().clone(), cu_del.borrow().clone());
        }
    });

    let mut count_labels: Vec<(&'static str, Label)> = Vec::new();
    for (i, (dir, label)) in cats.iter().enumerate() {
        let card = Button::new();
        card.style_context().add_class("cat-card");
        attach_pointer_cursor(&card);

        let box_c = GtkBox::new(Orientation::Vertical, 3);
        box_c.set_margin_top(6);
        box_c.set_margin_bottom(6);
        box_c.set_margin_start(6);
        box_c.set_margin_end(6);

        let name_lbl = Label::new(Some(label));
        name_lbl.set_halign(gtk::Align::Start);
        name_lbl.style_context().add_class("mini-title");

        let cnt = count_files_in(&dl_dir, dir);
        let cnt_lbl = Label::new(Some(&format!("{} {}", cnt, lang.tr("ta fayl", "files"))));
        cnt_lbl.set_halign(gtk::Align::Start);
        cnt_lbl.style_context().add_class("mini-count");

        box_c.pack_start(&name_lbl, false, false, 0);
        box_c.pack_start(&cnt_lbl, false, false, 0);
        card.add(&box_c);

        let target_dir = dir.to_string();
        let target_label = label.to_string();
        let (stk_c, rf_c, fe_c, bsa_c, dl_c) = (inner_stack.clone(), reload_folder.clone(), filter_entry.clone(), btn_sel_all.clone(), dl_dir.clone());
        card.connect_clicked(move |_| {
            let path = dl_c.join(&target_dir);
            fe_c.set_text("");
            bsa_c.set_label(lang.tr("Hammasini tanlash", "Select all"));
            stk_c.set_visible_child_name("browser");
            rf_c(path, target_label.clone());
        });

        grid.attach(&card, (i % 3) as i32, (i / 3) as i32, 1, 1);
        count_labels.push((*dir, cnt_lbl));
    }
    grid_view.pack_start(&grid, false, false, 0);

    let labels_rc = Rc::new(count_labels);
    let (stk_back, l_back, dl_back) = (inner_stack.clone(), labels_rc.clone(), dl_dir.clone());
    btn_back.connect_clicked(move |_| {
        for (d, l) in l_back.iter() {
            l.set_text(&format!("{} {}", count_files_in(&dl_back, d), lang.tr("ta fayl", "files")));
        }
        stk_back.set_visible_child_name("grid");
    });

    let btn_row = GtkBox::new(Orientation::Horizontal, 8);
    let btn_run = make_button(lang.tr("Hozir tartiblash", "Organize now"), "btn-accent");
    let btn_dry = make_button(lang.tr("Avval tekshirish", "Dry-run"), "btn-flat");
    let btn_refresh = make_button(lang.tr("Yangilash", "Refresh"), "btn-flat");
    let (sp_row, sp, busy_lbl) = make_spinner_row();

    btn_row.pack_start(&btn_run, false, false, 0);
    btn_row.pack_start(&btn_dry, false, false, 0);
    btn_row.pack_start(&btn_refresh, false, false, 0);
    btn_row.pack_start(&sp_row, false, false, 6);
    grid_view.pack_start(&btn_row, false, false, 0);

    let log_title = Label::new(Some(lang.tr("Oxirgi bajarilgan ishlar", "Recent activity")));
    log_title.set_halign(gtk::Align::Start);
    log_title.style_context().add_class("card-title");
    grid_view.pack_start(&log_title, false, false, 0);

    let (sc, tv) = make_text_view(&recent_organizer_log(lang));
    grid_view.pack_start(&sc, true, true, 0);

    let (sp1, bl1, tv1, l1, dl1) = (sp.clone(), busy_lbl.clone(), tv.clone(), labels_rc.clone(), dl_dir.clone());
    btn_refresh.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let (bc, t, lbls, dl_bg) = (btn.clone(), tv1.clone(), l1.clone(), dl1.clone());
        run_async_with_spinner(
            &sp1,
            &bl1,
            lang.tr("Yangilanmoqda…", "Refreshing…"),
            move || {
                let counts: Vec<usize> = cats.iter().map(|(d, _)| count_files_in(&dl_bg, d)).collect();
                (counts, recent_organizer_log(lang))
            },
            move |(counts, log)| {
                for ((_, l), c) in lbls.iter().zip(counts.iter()) {
                    l.set_text(&format!("{} {}", c, lang.tr("ta fayl", "files")));
                }
                set_tv_text(&t, &log);
                bc.set_sensitive(true);
            },
        );
    });

    let (sp2, bl2, tv2) = (sp.clone(), busy_lbl.clone(), tv.clone());
    btn_dry.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let (bc, t) = (btn.clone(), tv2.clone());
        run_async_with_spinner(
            &sp2,
            &bl2,
            lang.tr("Tekshirilmoqda…", "Checking…"),
            move || {
                let script = find_script("auto_organize.py");
                let dry = run_cmd("python3", &[&script, "--dry-run", "--cleanup"]);
                format!("{}\n{}\n\n{}", lang.tr("Tekshiruv natijasi:", "Dry-run preview:"), dry, recent_organizer_log(lang))
            },
            move |out| {
                set_tv_text(&t, &out);
                bc.set_sensitive(true);
            },
        );
    });

    let (sp3, bl3, tv3, l3, dl3) = (sp.clone(), busy_lbl.clone(), tv.clone(), labels_rc.clone(), dl_dir.clone());
    btn_run.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let (bc, t, lbls, dl_bg) = (btn.clone(), tv3.clone(), l3.clone(), dl3.clone());
        run_async_with_spinner(
            &sp3,
            &bl3,
            lang.tr("Tartiblanmoqda…", "Organizing…"),
            move || {
                let script = find_script("auto_organize.py");
                let _ = run_cmd("python3", &[&script, "--cleanup"]);
                let counts: Vec<usize> = cats.iter().map(|(d, _)| count_files_in(&dl_bg, d)).collect();
                (counts, format!("{}\n\n{}", lang.tr("Hammasi tartiblandi.", "Organization complete."), recent_organizer_log(lang)))
            },
            move |(counts, log)| {
                for ((_, l), c) in lbls.iter().zip(counts.iter()) {
                    l.set_text(&format!("{} {}", c, lang.tr("ta fayl", "files")));
                }
                set_tv_text(&t, &log);
                bc.set_sensitive(true);
            },
        );
    });

    inner_stack.add_named(&grid_view, "grid");
    inner_stack.add_named(&browser_view, "browser");
    outer.pack_start(&inner_stack, true, true, 0);
    outer
}

fn friendly_secrets_list(lang: Lang) -> String {
    let bin = find_script("secrets");
    let raw = run_cmd("python3", &[&bin, "list"]);
    let mut out = Vec::new();
    for line in raw.lines() {
        let clean = line
            .replace("[IDX]", "•")
            .replace("[ENC]", "✓")
            .replace("[BAK]", lang.tr("(eski nusxa)", "(backup)"));
        out.push(clean);
    }
    if out.is_empty() {
        lang.tr("Hozircha ro'yxat bo'sh.", "No entries indexed yet.").to_string()
    } else {
        out.join("\n")
    }
}

fn build_secrets_tab(cfg: &AppConfig) -> GtkBox {
    let lang = cfg.language;
    let root = GtkBox::new(Orientation::Vertical, 12);
    root.set_margin_top(16);
    root.set_margin_bottom(16);
    root.set_margin_start(18);
    root.set_margin_end(18);

    let info = Label::new(Some(lang.tr(
        "Bu bo'lim dasturlaringizdagi maxfiy sozlamalar qayerda joylashganini tez topishga yordam beradi.\nXavfsizlik uchun parollarning o'zi bu yerda ko'rsatilmaydi — faqat nomi va joyi chiqadi.",
        "Quickly locate where environment variables and credentials live across your projects.\nSecret values are never displayed here — only project and key names.",
    )));
    info.set_halign(gtk::Align::Start);
    info.style_context().add_class("info-banner");
    info.set_line_wrap(true);
    root.pack_start(&info, false, false, 0);

    let search_row = GtkBox::new(Orientation::Horizontal, 8);
    let entry = Entry::new();
    entry.set_placeholder_text(Some(lang.tr(
        "Qidirilayotgan nomni yozing (masalan: DATABASE_URL)",
        "Search key or project name (e.g., DATABASE_URL)",
    )));
    entry.set_hexpand(true);
    let btn_search = make_button(lang.tr("Topish", "Search"), "btn-accent");
    search_row.pack_start(&entry, true, true, 0);
    search_row.pack_start(&btn_search, false, false, 0);
    root.pack_start(&search_row, false, false, 0);

    let btn_row = GtkBox::new(Orientation::Horizontal, 8);
    let btn_list = make_button(lang.tr("Hammasini ko'rsatish", "List all"), "btn-flat");
    let btn_scan = make_button(lang.tr("Ro'yxatni yangilash", "Rescan"), "btn-flat");
    let btn_audit = make_button(lang.tr("Oxirgi tekshiruvlar", "Audit log"), "btn-flat");
    let (sp_row, sp, busy_lbl) = make_spinner_row();
    btn_row.pack_start(&btn_list, false, false, 0);
    btn_row.pack_start(&btn_scan, false, false, 0);
    btn_row.pack_start(&btn_audit, false, false, 0);
    btn_row.pack_start(&sp_row, false, false, 6);
    root.pack_start(&btn_row, false, false, 0);

    let (sc, tv) = make_text_view(&friendly_secrets_list(lang));
    root.pack_start(&sc, true, true, 0);

    let (e_s, sp_s, bl_s, tv_s) = (entry.clone(), sp.clone(), busy_lbl.clone(), tv.clone());
    let do_search = move || {
        let q = e_s.text().trim().to_string();
        let t = tv_s.clone();
        run_async_with_spinner(
            &sp_s,
            &bl_s,
            lang.tr("Qidirilmoqda…", "Searching…"),
            move || {
                if q.is_empty() {
                    friendly_secrets_list(lang)
                } else {
                    let bin = find_script("secrets");
                    run_cmd("python3", &[&bin, "search", &q])
                }
            },
            move |out| set_tv_text(&t, &out),
        );
    };
    let ds1 = do_search.clone();
    btn_search.connect_clicked(move |_| ds1());
    entry.connect_activate(move |_| do_search());

    let (sp_l, bl_l, tv_l) = (sp.clone(), busy_lbl.clone(), tv.clone());
    btn_list.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let (bc, t) = (btn.clone(), tv_l.clone());
        run_async_with_spinner(&sp_l, &bl_l, lang.tr("Yuklanmoqda…", "Loading…"), move || friendly_secrets_list(lang), move |out| {
            set_tv_text(&t, &out);
            bc.set_sensitive(true);
        });
    });

    let (sp_sc, bl_sc, tv_sc) = (sp.clone(), busy_lbl.clone(), tv.clone());
    btn_scan.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let (bc, t) = (btn.clone(), tv_sc.clone());
        run_async_with_spinner(
            &sp_sc,
            &bl_sc,
            lang.tr("Yangilanmoqda…", "Scanning…"),
            move || {
                let bin = find_script("secrets");
                let _ = run_cmd("python3", &[&bin, "scan", "--index-only"]);
                format!("{}\n\n{}", lang.tr("Ro'yxat yangilandi.", "Index updated."), friendly_secrets_list(lang))
            },
            move |out| {
                set_tv_text(&t, &out);
                bc.set_sensitive(true);
            },
        );
    });

    let (sp_a, bl_a, tv_a) = (sp.clone(), busy_lbl.clone(), tv.clone());
    btn_audit.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let (bc, t) = (btn.clone(), tv_a.clone());
        run_async_with_spinner(
            &sp_a,
            &bl_a,
            lang.tr("O'qilmoqda…", "Reading…"),
            || {
                let bin = find_script("secrets");
                run_cmd("python3", &[&bin, "audit", "-n", "25"])
            },
            move |out| {
                set_tv_text(&t, &out);
                bc.set_sensitive(true);
            },
        );
    });

    root
}

fn build_report_tab(cfg: &AppConfig) -> GtkBox {
    let lang = cfg.language;
    let root = GtkBox::new(Orientation::Vertical, 12);
    root.set_margin_top(16);
    root.set_margin_bottom(16);
    root.set_margin_start(18);
    root.set_margin_end(18);

    let text = match lang {
        Lang::Uz => format!(
            "System Manager v1.0 — Sozlamalar va qisqa qo'llanma\n\n\
             Konfiguratsiya fayli: ~/.config/system-manager/config.toml\n\
               • Downloads:  {}\n\
               • Workspace:  {}\n\
               • Projects:   {}\n\
               • Backups:    {}\n\
               • Secrets:    {}\n\n\
             Asosiy imkoniyatlar:\n\
               • Disk holatini jonli kuzatish\n\
               • Downloads fayllarini avtomatik saralash va xavfsiz Ehtiyot quti\n\
               • Dastur ichida tanlash, qidirish, filtrlash, nomini o'zgartirish, ko'chirish va o'chirish\n\
               • .env kalitlarni qiymatlarini ochmasdan qidirish\n\
               • O'zbek / Ingliz tilini bir klikda almashtirish\n",
            cfg.downloads_dir.display(),
            cfg.workspace_dir.display(),
            cfg.projects_dir.display(),
            cfg.backups_dir.display(),
            cfg.secrets_dir.display(),
        ),
        Lang::En => format!(
            "System Manager v1.0 — Configuration & Overview\n\n\
             Config file: ~/.config/system-manager/config.toml\n\
               • Downloads:  {}\n\
               • Workspace:  {}\n\
               • Projects:   {}\n\
               • Backups:    {}\n\
               • Secrets:    {}\n\n\
             Key features:\n\
               • Live disk usage and system health monitoring\n\
               • Automatic Downloads organization with safe Quarantine\n\
               • Built-in file browser with selection, async search/filter, rename, move, and safe delete\n\
               • Value-free .env key search with GPG vault support\n\
               • Instant UZ / EN language switching\n",
            cfg.downloads_dir.display(),
            cfg.workspace_dir.display(),
            cfg.projects_dir.display(),
            cfg.backups_dir.display(),
            cfg.secrets_dir.display(),
        ),
    };

    let (sc, _) = make_text_view(&text);
    root.pack_start(&sc, true, true, 0);
    root
}

fn search_recursive(
    dir: &Path,
    query: &str,
    cancel: &AtomicBool,
    out: &mut Vec<(String, String, String, String)>,
) {
    if cancel.load(Ordering::Relaxed) || out.len() >= MAX_GLOBAL_RESULTS {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.filter_map(Result::ok) {
        if cancel.load(Ordering::Relaxed) || out.len() >= MAX_GLOBAL_RESULTS {
            return;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy().to_string();
        let path = entry.path();
        if ft.is_dir() {
            if SKIP_DIRS.contains(&name.as_str()) {
                continue;
            }
            if name.to_lowercase().contains(query) {
                out.push((
                    name.clone(),
                    "DIR".to_string(),
                    "-".to_string(),
                    path.to_string_lossy().to_string(),
                ));
            }
            search_recursive(&path, query, cancel, out);
        } else if ft.is_file() && name.to_lowercase().contains(query) {
            let ext = file_ext_lower(&name);
            let kind = if ext.is_empty() { "-".to_string() } else { ext };
            let size = entry.metadata().map(|m| format_bytes(m.len())).unwrap_or_else(|_| "?".into());
            out.push((name, kind, size, path.to_string_lossy().to_string()));
        }
    }
}

fn build_global_search_tab(parent_win: &ApplicationWindow, cfg: &AppConfig) -> GtkBox {
    let lang = cfg.language;
    let root = GtkBox::new(Orientation::Vertical, 12);
    root.set_margin_top(16);
    root.set_margin_bottom(14);
    root.set_margin_start(18);
    root.set_margin_end(18);

    let info = Label::new(Some(lang.tr(
        "Butun kompyuter bo'ylab fayl va papkalarni tez qidirish (node_modules, .git, target, .cache chetlab o'tiladi).",
        "Fast global search for files and folders (skips node_modules, .git, target, .cache).",
    )));
    info.set_halign(gtk::Align::Start);
    info.style_context().add_class("muted-text");
    info.set_line_wrap(true);
    root.pack_start(&info, false, false, 0);

    let search_row = GtkBox::new(Orientation::Horizontal, 8);
    let entry = Entry::new();
    entry.set_placeholder_text(Some(lang.tr(
        "Qidirilayotgan fayl yoki papka nomi…",
        "File or folder name to search…",
    )));
    entry.set_hexpand(true);

    let scope = ComboBoxText::new();
    scope.append(Some("all"), lang.tr("Hammasi (~ + workspace)", "All (~ + workspace)"));
    scope.append(Some("downloads"), lang.tr("Faqat Downloads", "Downloads only"));
    scope.append(Some("projects"), lang.tr("Faqat Projects", "Projects only"));
    scope.set_active(Some(0));

    let btn_search = make_button(lang.tr("Qidirish", "Search"), "btn-accent");
    let btn_cancel = make_button(lang.tr("Bekor qilish", "Cancel"), "btn-flat");
    btn_cancel.set_sensitive(false);

    search_row.pack_start(&entry, true, true, 0);
    search_row.pack_start(&scope, false, false, 0);
    search_row.pack_start(&btn_search, false, false, 0);
    search_row.pack_start(&btn_cancel, false, false, 0);
    root.pack_start(&search_row, false, false, 0);

    let store = ListStore::new(&[
        String::static_type(),
        String::static_type(),
        String::static_type(),
        String::static_type(),
    ]);
    let tree = TreeView::with_model(&store);
    tree.set_headers_visible(true);
    tree.style_context().add_class("file-list");

    for (col_idx, title, min_w, expand) in [
        (0, lang.tr("Nomi", "Name"), 200, true),
        (1, lang.tr("Turi", "Type"), 70, false),
        (2, lang.tr("Hajmi", "Size"), 84, false),
        (3, lang.tr("Manzil", "Path"), 260, true),
    ] {
        let col = TreeViewColumn::new();
        col.set_title(title);
        col.set_min_width(min_w);
        col.set_expand(expand);
        col.set_resizable(true);
        let r = CellRendererText::new();
        TreeViewColumnExt::pack_start(&col, &r, expand);
        TreeViewColumnExt::add_attribute(&col, &r, "text", col_idx);
        tree.append_column(&col);
    }

    let sc = ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    sc.set_policy(PolicyType::Automatic, PolicyType::Automatic);
    sc.set_vexpand(true);
    sc.style_context().add_class("code-frame");
    sc.add(&tree);
    root.pack_start(&sc, true, true, 0);

    let action_row = GtkBox::new(Orientation::Horizontal, 8);
    let btn_open = make_button(lang.tr("Ochish", "Open"), "btn-accent");
    let btn_reveal = make_button(lang.tr("Joyini ochish", "Open folder"), "btn-flat");
    let btn_copy = make_button(lang.tr("Yo'lni nusxalash", "Copy path"), "btn-flat");
    let (sp_row, sp, busy_lbl) = make_spinner_row();
    let status_lbl = Label::new(Some(""));
    status_lbl.set_halign(gtk::Align::End);
    status_lbl.set_hexpand(true);
    status_lbl.style_context().add_class("muted-text");

    action_row.pack_start(&btn_open, false, false, 0);
    action_row.pack_start(&btn_reveal, false, false, 0);
    action_row.pack_start(&btn_copy, false, false, 0);
    action_row.pack_start(&sp_row, false, false, 6);
    action_row.pack_start(&status_lbl, true, true, 0);
    root.pack_start(&action_row, false, false, 0);

    let active_cancel: Rc<RefCell<Option<Arc<AtomicBool>>>> = Rc::new(RefCell::new(None));
    let search_gen = Arc::new(AtomicU64::new(0));

    let dl_cfg = cfg.downloads_dir.clone();
    let pr_cfg = cfg.projects_dir.clone();
    let ws_cfg = cfg.workspace_dir.clone();

    let run_search: Rc<dyn Fn()> = {
        let (e_c, sc_c, st_c, sl_c, sp_c, bl_c, bc_c, ac_c, sg_c) = (
            entry.clone(), scope.clone(), store.clone(), status_lbl.clone(),
            sp.clone(), busy_lbl.clone(), btn_cancel.clone(), active_cancel.clone(),
            search_gen.clone(),
        );
        Rc::new(move || {
            let q = e_c.text().trim().to_lowercase();
            if q.is_empty() {
                sl_c.set_text(lang.tr("Qidirish uchun nom yozing", "Enter a search term"));
                return;
            }
            if let Some(prev) = ac_c.borrow_mut().take() {
                prev.store(true, Ordering::Relaxed);
            }
            let gen = sg_c.fetch_add(1, Ordering::SeqCst) + 1;
            let cancel = Arc::new(AtomicBool::new(false));
            *ac_c.borrow_mut() = Some(cancel.clone());

            let scope_id = sc_c.active_id().map(|s| s.to_string()).unwrap_or_else(|| "all".into());
            let mut roots = Vec::new();
            match scope_id.as_str() {
                "downloads" => roots.push(dl_cfg.clone()),
                "projects" => roots.push(pr_cfg.clone()),
                _ => {
                    roots.push(home_dir());
                    if ws_cfg != home_dir() && ws_cfg.exists() {
                        roots.push(ws_cfg.clone());
                    }
                }
            }

            st_c.clear();
            sp_c.start();
            sp_c.set_visible(true);
            bl_c.set_text(lang.tr("Qidirilmoqda…", "Searching…"));
            bl_c.set_visible(true);
            bc_c.set_sensitive(true);
            sl_c.set_text("");

            let (tx, rx) = mpsc::channel::<Vec<(String, String, String, String)>>();
            let cancel_bg = cancel.clone();
            thread::spawn(move || {
                let mut results = Vec::new();
                for r in roots {
                    if cancel_bg.load(Ordering::Relaxed) || results.len() >= MAX_GLOBAL_RESULTS {
                        break;
                    }
                    search_recursive(&r, &q, &cancel_bg, &mut results);
                }
                let _ = tx.send(results);
            });

            let (st_u, sl_u, sp_u, bl_u, bc_u, sg_u) = (
                st_c.clone(), sl_c.clone(), sp_c.clone(), bl_c.clone(), bc_c.clone(), sg_c.clone(),
            );
            glib::timeout_add_local(Duration::from_millis(24), move || {
                if sg_u.load(Ordering::SeqCst) != gen {
                    return glib::ControlFlow::Break;
                }
                match rx.try_recv() {
                    Ok(rows) => {
                        let n = rows.len();
                        for (name, kind, size, path) in &rows {
                            st_u.insert_with_values(None, &[(0, name), (1, kind), (2, size), (3, path)]);
                        }
                        let cap_note = if n >= MAX_GLOBAL_RESULTS {
                            lang.tr(" (limit)", " (capped)")
                        } else {
                            ""
                        };
                        sl_u.set_text(&format!(
                            "{}: {}{}",
                            lang.tr("Topildi", "Found"),
                            n,
                            cap_note
                        ));
                        sp_u.stop();
                        sp_u.set_visible(false);
                        bl_u.set_visible(false);
                        bc_u.set_sensitive(false);
                        glib::ControlFlow::Break
                    }
                    Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        sp_u.stop();
                        sp_u.set_visible(false);
                        bl_u.set_visible(false);
                        bc_u.set_sensitive(false);
                        glib::ControlFlow::Break
                    }
                }
            });
        })
    };

    let rs1 = run_search.clone();
    btn_search.connect_clicked(move |_| rs1());
    let rs2 = run_search;
    entry.connect_activate(move |_| rs2());

    let (ac_x, sp_x, bl_x, sl_x) = (active_cancel, sp, busy_lbl, status_lbl);
    btn_cancel.connect_clicked(move |b| {
        if let Some(flag) = ac_x.borrow_mut().take() {
            flag.store(true, Ordering::Relaxed);
        }
        sp_x.stop();
        sp_x.set_visible(false);
        bl_x.set_visible(false);
        b.set_sensitive(false);
        sl_x.set_text(lang.tr("Bekor qilindi", "Cancelled"));
    });

    let selected_path = {
        let (tr_s, st_s) = (tree.clone(), store.clone());
        move || -> Option<String> {
            let (_, iter) = tr_s.selection().selected()?;
            st_s.value(&iter, 3).get::<String>().ok()
        }
    };

    let st_dc = store;
    tree.connect_row_activated(move |_, path, _| {
        if let Some(iter) = st_dc.iter(path) {
            if let Ok(full_path) = st_dc.value(&iter, 3).get::<String>() {
                let _ = Command::new("xdg-open").arg(full_path).spawn();
            }
        }
    });

    let sp_o = selected_path.clone();
    btn_open.connect_clicked(move |_| {
        if let Some(p) = sp_o() {
            let _ = Command::new("xdg-open").arg(p).spawn();
        }
    });

    let sp_r = selected_path.clone();
    btn_reveal.connect_clicked(move |_| {
        if let Some(p) = sp_r() {
            let pp = PathBuf::from(&p);
            let target = if pp.is_dir() { pp } else { pp.parent().map(Path::to_path_buf).unwrap_or(pp) };
            let _ = Command::new("xdg-open").arg(target).spawn();
        }
    });

    let pw_cp = parent_win.clone();
    btn_copy.connect_clicked(move |_| {
        if let Some(p) = selected_path() {
            gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&p);
            show_info_message(&pw_cp, lang.tr("Yo'l nusxalandi.", "Path copied."), lang);
        }
    });

    root
}

fn load_css() {
    let provider = CssProvider::new();
    let css = r#"
        window {
            background-color: #16181d;
            color: #e4e6eb;
            font-family: "Ubuntu", "Inter", "Noto Sans", sans-serif;
            font-size: 13px;
        }
        .header-bar { background-color: #1c1f26; border-bottom: 1px solid #2a2f3a; }
        .header-title { font-size: 17px; font-weight: 700; color: #f2f4f8; letter-spacing: -0.2px; }
        .header-sub { font-size: 12px; color: #8b94a5; }
        .muted-text { font-size: 12.5px; color: #9aa3b2; }
        .busy-label { font-size: 12px; color: #9aa3b2; }
        .switcher button {
            background: transparent; color: #8b94a5; border: none; border-radius: 6px;
            padding: 6px 14px; font-weight: 500; box-shadow: none;
            transition: background-color 140ms ease, color 140ms ease;
        }
        .switcher button:hover { background-color: #252a34; color: #e4e6eb; }
        .switcher button:checked { background-color: #2b3240; color: #f2f4f8; font-weight: 600; }
        .card { background-color: #1e2128; border-radius: 8px; border: 1px solid #2a2f3a; }
        button.cat-card {
            background-color: #1e2128; border-radius: 8px; border: 1px solid #2a2f3a;
            box-shadow: none; padding: 4px 6px;
            transition: background-color 130ms ease, border-color 130ms ease;
        }
        button.cat-card:hover { background-color: #252b36; border-color: #3d63dd; }
        button.cat-card:active { background-color: #1a1e26; border-color: #5b82f2; padding-top: 5px; padding-bottom: 3px; }
        .card-title { font-size: 14px; font-weight: 600; color: #f2f4f8; }
        .card-sub { font-size: 12px; color: #9aa3b2; }
        .mini-title { font-size: 13px; font-weight: 600; color: #e4e6eb; }
        .mini-count { font-size: 12px; color: #8b94a5; }
        .hint-ok { font-size: 11.5px; color: #6fd39b; }
        .status-key { color: #e4e6eb; font-size: 13px; font-weight: 500; }
        .status-desc { color: #8b94a5; font-size: 11.5px; }
        .badge-ok {
            background-color: #1f3329; color: #6fd39b; border: 1px solid #2c4a3b;
            border-radius: 5px; padding: 3px 10px; font-size: 11.5px; font-weight: 600;
        }
        .badge-warn {
            background-color: #362a1d; color: #e5b869; border: 1px solid #4d3b27;
            border-radius: 5px; padding: 3px 10px; font-size: 11.5px; font-weight: 600;
        }
        .info-banner {
            background-color: #1e2430; border: 1px solid #2e384b; border-radius: 6px;
            padding: 10px 12px; color: #cbd5e6; font-size: 12.5px;
        }
        button.btn-flat {
            background-color: #252a34; color: #e4e6eb; border: 1px solid #353c4a;
            border-radius: 6px; padding: 6px 12px; font-weight: 500; box-shadow: none;
            transition: background-color 120ms ease, border-color 120ms ease;
        }
        button.btn-flat:hover { background-color: #2e3441; border-color: #464f61; }
        button.btn-flat:active { background-color: #1d2129; border-color: #5b82f2; padding-top: 7px; padding-bottom: 5px; }
        button.btn-accent {
            background-color: #3d63dd; color: #ffffff; border: 1px solid #4b70e8;
            border-radius: 6px; padding: 6px 14px; font-weight: 600; box-shadow: none;
            transition: background-color 120ms ease, border-color 120ms ease;
        }
        button.btn-accent:hover { background-color: #4b70e8; border-color: #5c80f0; }
        button.btn-accent:active { background-color: #3051bd; padding-top: 7px; padding-bottom: 5px; }
        button.btn-danger {
            background-color: #3a2326; color: #f0a1a8; border: 1px solid #593237;
            border-radius: 6px; padding: 6px 12px; font-weight: 500; box-shadow: none;
            transition: background-color 120ms ease, border-color 120ms ease;
        }
        button.btn-danger:hover { background-color: #4d2c30; border-color: #bf616a; }
        button.btn-danger:active { background-color: #2e1b1e; padding-top: 7px; padding-bottom: 5px; }
        button.btn-lang {
            background-color: #252a34; color: #cbd2de; border: 1px solid #353c4a;
            border-radius: 6px; padding: 4px 10px; font-size: 11.5px; font-weight: 600;
            box-shadow: none;
        }
        button.btn-lang:hover { background-color: #2e3441; border-color: #5b82f2; color: #ffffff; }
        button:disabled { opacity: 0.55; }
        entry {
            background-color: #121418; color: #e4e6eb; border: 1px solid #2e3441;
            border-radius: 6px; padding: 6px 10px; transition: border-color 120ms ease;
        }
        entry:focus { border-color: #3d63dd; }
        combobox button {
            background-color: #252a34; color: #e4e6eb; border: 1px solid #353c4a;
            border-radius: 6px; padding: 5px 10px; box-shadow: none;
        }
        .code-frame { border: 1px solid #2a2f3a; border-radius: 8px; }
        textview, textview text { background-color: #121418; color: #d6dbe5; font-size: 13px; }
        treeview.file-list { background-color: #121418; color: #e4e6eb; font-size: 12.5px; }
        treeview.file-list:selected { background-color: #263963; color: #ffffff; }
        treeview.file-list header button {
            background-color: #1c1f26; color: #9aa3b2; border: none;
            border-bottom: 1px solid #2a2f3a; font-weight: 600; padding: 6px 8px;
        }
        progressbar trough { min-height: 12px; border-radius: 6px; background-color: #2a2f3a; border: none; }
        progressbar progress { min-height: 12px; border-radius: 6px; background-color: #3d63dd; border: none; }
        progressbar text { color: #cbd2de; font-size: 11px; margin-top: 2px; }
    "#;
    let _ = provider.load_from_data(css.as_bytes());
    if let Some(screen) = gdk::Screen::default() {
        gtk::StyleContext::add_provider_for_screen(
            &screen,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

fn populate_window(win: &ApplicationWindow, cfg: AppConfig) {
    for child in win.children() {
        win.remove(&child);
    }
    let lang = cfg.language;
    win.set_title(lang.tr("Kompyuter boshqaruvi", "System Manager"));

    let outer = GtkBox::new(Orientation::Vertical, 0);

    let header = GtkBox::new(Orientation::Vertical, 3);
    header.style_context().add_class("header-bar");

    let header_inner = GtkBox::new(Orientation::Horizontal, 14);
    header_inner.set_margin_top(14);
    header_inner.set_margin_bottom(12);
    header_inner.set_margin_start(18);
    header_inner.set_margin_end(18);

    let title_col = GtkBox::new(Orientation::Vertical, 2);
    let h_title = Label::new(Some(lang.tr("Kompyuter boshqaruvi", "System Manager")));
    h_title.set_halign(gtk::Align::Start);
    h_title.style_context().add_class("header-title");
    let h_sub = Label::new(Some(lang.tr(
        "Disk holati • Fayllar boshqaruvi • Maxfiy sozlamalar",
        "Disk health • File manager • Secrets vault",
    )));
    h_sub.set_halign(gtk::Align::Start);
    h_sub.style_context().add_class("header-sub");
    title_col.pack_start(&h_title, false, false, 0);
    title_col.pack_start(&h_sub, false, false, 0);

    let stack = Stack::new();
    stack.set_transition_type(StackTransitionType::Crossfade);
    stack.set_transition_duration(180);

    stack.add_titled(&build_overview_tab(&cfg), "overview", lang.tr("Bosh sahifa", "Overview"));
    stack.add_titled(&build_organizer_tab(win, &cfg), "organizer", lang.tr("Fayllar", "Files"));
    stack.add_titled(&build_global_search_tab(win, &cfg), "search", lang.tr("Qidiruv", "Search"));
    stack.add_titled(&build_secrets_tab(&cfg), "secrets", lang.tr("Maxfiy sozlamalar", "Secrets"));
    stack.add_titled(&build_report_tab(&cfg), "report", lang.tr("Sozlamalar", "About"));

    let switcher = StackSwitcher::new();
    switcher.set_stack(Some(&stack));
    switcher.set_valign(gtk::Align::Center);
    switcher.style_context().add_class("switcher");
    for child in switcher.children() {
        attach_pointer_cursor(&child);
    }

    let btn_lang = make_button(if lang == Lang::Uz { "UZ → EN" } else { "EN → UZ" }, "btn-lang");
    btn_lang.set_valign(gtk::Align::Center);
    let win_c = win.clone();
    let cfg_c = cfg.clone();
    btn_lang.connect_clicked(move |_| {
        let mut next = cfg_c.clone();
        next.language = if next.language == Lang::Uz { Lang::En } else { Lang::Uz };
        save_config(&next);
        populate_window(&win_c, next);
    });

    header_inner.pack_start(&title_col, true, true, 0);
    header_inner.pack_start(&switcher, false, false, 0);
    header_inner.pack_start(&btn_lang, false, false, 0);
    header.pack_start(&header_inner, false, false, 0);

    outer.pack_start(&header, false, false, 0);
    outer.pack_start(&stack, true, true, 0);

    win.add(&outer);
    win.show_all();
}

fn build_ui(app: &Application) {
    load_css();
    let cfg = load_config();
    let win = ApplicationWindow::new(app);
    win.set_default_size(980, 650);
    populate_window(&win, cfg);
}

fn main() {
    let app = Application::builder()
        .application_id("uz.baxtiyor.SystemManager")
        .build();
    app.connect_activate(build_ui);
    app.run();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sm_test_{}_{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn test_unique_dest_handles_collision() {
        let dir = temp_dir("unique");
        let first = unique_dest(&dir, "report.pdf");
        assert_eq!(first, dir.join("report.pdf"));
        let _ = fs::write(&first, b"a");
        let second = unique_dest(&dir, "report.pdf");
        assert_eq!(second, dir.join("report_1.pdf"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_safe_move_never_overwrites() {
        let src_dir = temp_dir("mv_src");
        let dst_dir = temp_dir("mv_dst");
        let existing = dst_dir.join("notes.txt");
        let src = src_dir.join("notes.txt");
        let _ = fs::write(&existing, b"old");
        let _ = fs::write(&src, b"new");

        let moved = safe_move_file(&src, &dst_dir);
        assert!(moved.is_ok());
        assert_eq!(fs::read(&existing).ok().as_deref(), Some(b"old".as_slice()));
        assert_eq!(
            moved.ok().and_then(|p| fs::read(p).ok()).as_deref(),
            Some(b"new".as_slice())
        );
        let _ = fs::remove_dir_all(&src_dir);
        let _ = fs::remove_dir_all(&dst_dir);
    }

    #[test]
    fn test_is_safe_to_delete_guards_dangerous_paths() {
        let root = temp_dir("del_guard");
        let ok_file = root.join("sample.txt");
        let _ = fs::write(&ok_file, b"ok");
        let link = root.join("link.txt");
        let _ = std::os::unix::fs::symlink(&ok_file, &link);

        assert!(!is_safe_to_delete(Path::new(""), &root));
        assert!(!is_safe_to_delete(Path::new("/"), &root));
        assert!(!is_safe_to_delete(&home_dir(), &root));
        assert!(!is_safe_to_delete(&root, &root));
        assert!(!is_safe_to_delete(&link, &root));
        assert!(is_safe_to_delete(&ok_file, &root));

        let _ = fs::remove_dir_all(&root);
    }
}
