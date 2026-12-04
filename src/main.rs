#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod mule;

use eframe::egui::{
    self, text::LayoutJob, Align, Color32, CornerRadius, FontId, Key, Layout, Margin, RichText,
    Sense, TextFormat, Vec2, Visuals,
};
use egui_extras::{Column, TableBuilder};
use mule::{Cat, Index, Insight, Repo, Special, INSIGHTS};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ───────────────────────────── data types ─────────────────────────────

#[derive(Clone)]
pub struct Hit {
    path: String,
    line: u64,
    col: usize,
    text: String,
    ranges: Vec<(usize, usize)>, // byte ranges of matches within `text`
    // MuleSoft extras
    repo: String,
    rel: String, // path relative to repo
    kind: &'static str,
    flow: String,
    value: String,
    info: String,
}

enum Msg {
    Hit(Hit),
    Index(Arc<Index>),
    Done {
        elapsed: Duration,
        error: Option<String>,
        truncated: bool,
        summary: Vec<String>,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum CaseMode {
    Smart,
    Sensitive,
    Insensitive,
}

#[derive(Clone, Copy, PartialEq)]
enum PathStyle {
    Relative,
    FileName,
    Full,
}

#[derive(Clone, Copy, PartialEq)]
enum SortBy {
    Found,
    Repo,
    Path,
    MostMatches,
    Value,
}

#[derive(Clone, Copy, PartialEq)]
enum ExportKind {
    Markdown,
    Csv,
    Tsv,
    Json,
}

#[derive(Clone, Copy, PartialEq)]
enum View {
    Table,
    Matrix,
}

#[derive(Clone)]
struct SearchOpts {
    rg: String,
    query: String,
    root: String,
    case: CaseMode,
    regex: bool,
    word: bool,
    hidden: bool,
    no_ignore: bool,
    globs: String,
    file_type: String,
    max_results: usize,
    max_per_file: usize,
}

#[derive(Clone, Copy)]
struct Fmt {
    show_repo: bool,
    show_file: bool,
    show_line: bool,
    show_col: bool,
    show_flow: bool,
    show_value: bool,
    show_info: bool,
    path_style: PathStyle,
    group: bool,
    sort: SortBy,
    font_size: f32,
    striped: bool,
    highlight: bool,
    trim_ws: bool,
    compact: bool,
    dark: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum C {
    Repo,
    File,
    Line,
    Col,
    Flow,
    Value,
    Info,
    Match,
}

enum Act {
    Open(usize),
    Folder(usize),
    CopyPath(usize),
    CopyLoc(usize),
    CopyText(usize),
    CopyValue(usize),
    Filter(String),
}

struct MRow {
    repo: String,
    key: String,
    vals: Vec<Option<String>>,
    differs: bool,
}

struct Job {
    o: SearchOpts,
    paths: Vec<String>,
    repos: Vec<(String, String)>,
    globs: Vec<String>,
    insight: Option<usize>,
    mask: bool,
    mule: bool,
}

// ───────────────────────────── ripgrep runner ─────────────────────────────

fn run_search(job: Job, tx: Sender<Msg>, ctx: egui::Context, cancel: Arc<AtomicBool>) {
    let start = Instant::now();
    let finish = |error: Option<String>, truncated: bool, summary: Vec<String>| {
        let _ = tx.send(Msg::Done {
            elapsed: start.elapsed(),
            error,
            truncated,
            summary,
        });
        ctx.request_repaint();
    };

    let o = &job.o;
    let ins: Option<&Insight> = job.insight.map(|i| &INSIGHTS[i]);

    let mut cmd = Command::new(&o.rg);
    cmd.arg("--json");
    if ins.is_some() {
        // insight patterns are always regex and carry their own (?i) flags;
        // they also ignore the result caps so counts are complete
        cmd.arg("--case-sensitive");
    } else {
        cmd.arg(match o.case {
            CaseMode::Smart => "--smart-case",
            CaseMode::Sensitive => "--case-sensitive",
            CaseMode::Insensitive => "--ignore-case",
        });
        if !o.regex {
            cmd.arg("--fixed-strings");
        }
        if o.word {
            cmd.arg("--word-regexp");
        }
        if o.max_per_file > 0 {
            cmd.args(["--max-count", &o.max_per_file.to_string()]);
        }
    }
    if o.hidden {
        cmd.arg("--hidden");
    }
    if o.no_ignore {
        cmd.arg("--no-ignore");
    }
    for g in &job.globs {
        cmd.args(["--glob", g]);
    }
    for t in o
        .file_type
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
    {
        cmd.args(["--type", t]);
    }
    cmd.arg("-e").arg(&o.query).arg("--").args(&job.paths);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            finish(
                Some(format!(
                    "Could not start '{}': {e}\nIs ripgrep on your PATH? You can set the path in Options → Search.",
                    o.rg
                )),
                false,
                vec![],
            );
            return;
        }
    };

    let stdout = child.stdout.take().unwrap();
    let err_thread = child.stderr.take().map(|mut e| {
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = e.read_to_string(&mut s);
            s
        })
    });

    // property index for placeholder / scheduler resolution
    let needs_index = matches!(
        ins.map(|i| i.special),
        Some(Special::Scheduler | Special::Placeholders | Special::UndefinedPlaceholders)
    );
    let index: Arc<Index> = if needs_index {
        let ix = Arc::new(mule::build_index(&job.repos));
        let _ = tx.send(Msg::Index(ix.clone()));
        ix
    } else {
        Arc::new(Vec::new())
    };
    let compiled = ins.map(mule::Compiled::new);
    let mut cache = mule::FileCache::new();
    let mut stats = mule::Stats::default();

    let max_results = if ins.is_some() { 0 } else { o.max_results };
    let mut count = 0usize;
    let mut truncated = false;
    let mut aborted = false;

    for line in BufReader::new(stdout).lines() {
        if cancel.load(Ordering::Relaxed) {
            aborted = true;
            break;
        }
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v["type"].as_str() != Some("match") {
            continue;
        }
        let d = &v["data"];
        let (Some(path), Some(raw)) = (d["path"]["text"].as_str(), d["lines"]["text"].as_str())
        else {
            continue; // non-UTF-8 path or line
        };

        let mut text = raw.trim_end_matches(['\r', '\n']).to_string();
        if text.len() > 1000 {
            let mut cut = 1000;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push('…');
        }

        let mut ranges = Vec::new();
        if let Some(subs) = d["submatches"].as_array() {
            for s in subs {
                if let (Some(a), Some(b)) = (s["start"].as_u64(), s["end"].as_u64()) {
                    let (a, b) = (a as usize, b as usize);
                    if b <= text.len() {
                        ranges.push((a, b));
                    }
                }
            }
        }
        let col = ranges
            .first()
            .map(|r| {
                text.get(..r.0)
                    .map(|s| s.chars().count() + 1)
                    .unwrap_or(r.0 + 1)
            })
            .unwrap_or(1);

        let (repo, rel) = job
            .repos
            .iter()
            .find(|(_, p)| path.starts_with(p.as_str()))
            .map(|(n, p)| {
                (
                    n.clone(),
                    path[p.len()..].trim_start_matches(['\\', '/']).to_string(),
                )
            })
            .unwrap_or_default();
        let line_no = d["line_number"].as_u64().unwrap_or(0);
        let flow = if job.mule && path.to_ascii_lowercase().ends_with(".xml") {
            cache.flow_at(path, line_no)
        } else {
            String::new()
        };

        let hit = Hit {
            path: path.to_string(),
            line: line_no,
            col,
            text,
            ranges,
            repo,
            rel,
            kind: mule::kind_of(path),
            flow,
            value: String::new(),
            info: String::new(),
        };

        let out = match (&compiled, ins) {
            (Some(c), Some(i)) => mule::process(i, c, hit, &mut cache, &index, job.mask, &mut stats),
            _ => vec![hit],
        };
        for h in out {
            if tx.send(Msg::Hit(h)).is_err() {
                aborted = true; // UI dropped this search
                break;
            }
            count += 1;
        }
        if aborted {
            break;
        }
        ctx.request_repaint();
        if max_results > 0 && count >= max_results {
            truncated = true;
            break;
        }
    }

    if aborted || truncated {
        let _ = child.kill();
    }
    let _ = child.wait();
    let stderr_text = err_thread
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let error = if count == 0 && !aborted && !stderr_text.trim().is_empty() {
        Some(stderr_text.trim().to_string())
    } else {
        None
    };
    let summary = ins.map(|i| mule::summary_lines(i, &stats)).unwrap_or_default();
    finish(error, truncated, summary);
}

// ───────────────────────────── helpers ─────────────────────────────

fn abs_path(p: &str) -> String {
    std::path::absolute(p)
        .map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_else(|_| p.to_string())
}

fn display_path(h: &Hit, root: &str, style: PathStyle) -> String {
    match style {
        PathStyle::Full => h.path.clone(),
        PathStyle::FileName => std::path::Path::new(&h.path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| h.path.clone()),
        PathStyle::Relative => {
            if !h.rel.is_empty() {
                return h.rel.clone();
            }
            let r = root.trim_end_matches(['\\', '/']);
            h.path
                .strip_prefix(r)
                .map(|s| s.trim_start_matches(['\\', '/']))
                .filter(|s| !s.is_empty())
                .unwrap_or(&h.path)
                .to_string()
        }
    }
}

fn shell(cmdline: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("cmd")
            .arg("/C")
            .raw_arg(format!("\"{cmdline}\""))
            .creation_flags(0x0800_0000)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("sh").arg("-c").arg(cmdline).spawn();
    }
}

fn csv_escape(s: &str, sep: char) -> String {
    if s.contains(sep) || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn render_table(header: &[String], rows: &[Vec<String>], kind: ExportKind) -> String {
    match kind {
        ExportKind::Json => serde_json::to_string_pretty(
            &rows
                .iter()
                .map(|r| {
                    let m: serde_json::Map<String, Value> = header
                        .iter()
                        .zip(r)
                        .map(|(h, v)| (h.clone(), Value::String(v.clone())))
                        .collect();
                    Value::Object(m)
                })
                .collect::<Vec<_>>(),
        )
        .unwrap_or_default(),
        ExportKind::Csv | ExportKind::Tsv => {
            let sep = if kind == ExportKind::Csv { ',' } else { '\t' };
            let sep_s = sep.to_string();
            let mut s = header.join(&sep_s);
            s.push('\n');
            for r in rows {
                s += &r.iter().map(|c| csv_escape(c, sep)).collect::<Vec<_>>().join(&sep_s);
                s.push('\n');
            }
            s
        }
        ExportKind::Markdown => {
            let esc = |c: &String| c.replace('|', "\\|").replace('\n', " ");
            let mut s = format!("| {} |\n", header.join(" | "));
            s += &format!("|{}\n", "---|".repeat(header.len()));
            for r in rows {
                s += &format!("| {} |\n", r.iter().map(esc).collect::<Vec<_>>().join(" | "));
            }
            s
        }
    }
}

fn highlight_job(h: &Hit, f: &Fmt, dark: bool) -> LayoutJob {
    let mut text = h.text.as_str();
    let mut off = 0usize;
    if f.trim_ws {
        let t = text.trim_start();
        off = text.len() - t.len();
        text = t;
    }
    let font = FontId::monospace(f.font_size);
    let base = if dark {
        Color32::from_gray(210)
    } else {
        Color32::from_gray(40)
    };
    let (hl_bg, hl_fg) = if dark {
        (Color32::from_rgb(120, 90, 0), Color32::from_rgb(255, 230, 150))
    } else {
        (Color32::from_rgb(255, 235, 130), Color32::BLACK)
    };

    let mut job = LayoutJob::default();
    let plain = |job: &mut LayoutJob, s: &str| {
        if !s.is_empty() {
            job.append(s, 0.0, TextFormat::simple(font.clone(), base));
        }
    };
    let mut pos = 0usize;
    if f.highlight {
        for &(a, b) in &h.ranges {
            let (a, b) = (a.saturating_sub(off), b.saturating_sub(off));
            if a < pos
                || a >= b
                || b > text.len()
                || !text.is_char_boundary(a)
                || !text.is_char_boundary(b)
            {
                continue;
            }
            plain(&mut job, &text[pos..a]);
            job.append(
                &text[a..b],
                0.0,
                TextFormat {
                    font_id: font.clone(),
                    color: hl_fg,
                    background: hl_bg,
                    ..Default::default()
                },
            );
            pos = b;
        }
    }
    plain(&mut job, &text[pos..]);
    job
}

fn logo(ui: &mut egui::Ui, size: f32) -> egui::Response {
    let colors = [
        Color32::from_rgb(66, 133, 244),
        Color32::from_rgb(234, 67, 53),
        Color32::from_rgb(251, 188, 5),
        Color32::from_rgb(66, 133, 244),
        Color32::from_rgb(52, 168, 83),
        Color32::from_rgb(234, 67, 53),
        Color32::from_rgb(251, 188, 5),
    ];
    let mut job = LayoutJob::default();
    for (i, c) in "Grepple".chars().enumerate() {
        job.append(
            &c.to_string(),
            0.0,
            TextFormat::simple(FontId::proportional(size), colors[i % colors.len()]),
        );
    }
    ui.add(egui::Label::new(job).sense(Sense::click()))
}

fn settings_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("HOME"))?;
    let mut p = std::path::PathBuf::from(base);
    p.push("Grepple");
    let _ = std::fs::create_dir_all(&p);
    p.push("settings.json");
    Some(p)
}

// ───────────────────────────── app ─────────────────────────────

struct App {
    o: SearchOpts,
    f: Fmt,
    editor_cmd: String,

    // MuleSoft mode
    mule_mode: bool,
    repos: Vec<Repo>,
    repo_text: String,
    cats: [bool; 8],
    mask: bool,
    active_insight: Option<usize>,
    role_filter: u8,
    index: Arc<Index>,
    view: View,
    matrix: Vec<MRow>,
    menvs: Vec<String>,
    only_diff: bool,

    // results
    hits: Vec<Hit>,
    rows: Vec<usize>,
    file_count: usize,
    dirty: bool,
    filter: String,
    repo_filter: Option<String>,
    repo_counts: Vec<(String, usize)>,
    value_counts: Vec<(String, usize)>,
    distinct_values: usize,
    summary: Vec<String>,

    rx: Option<Receiver<Msg>>,
    cancel: Arc<AtomicBool>,
    running: bool,
    started: Instant,
    elapsed: Duration,
    error: Option<String>,
    truncated: bool,

    searched: bool,
    lucky: bool,
    show_opts: bool,
    tab: usize,
    export_kind: ExportKind,
    selected: Option<usize>,
    focus_search: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let root = std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| ".".into());
        let mut app = Self {
            o: SearchOpts {
                rg: "rg".into(),
                query: String::new(),
                root,
                case: CaseMode::Smart,
                regex: true,
                word: false,
                hidden: false,
                no_ignore: false,
                globs: String::new(),
                file_type: String::new(),
                max_results: 5000,
                max_per_file: 0,
            },
            f: Fmt {
                show_repo: true,
                show_file: true,
                show_line: true,
                show_col: false,
                show_flow: true,
                show_value: false,
                show_info: false,
                path_style: PathStyle::Relative,
                group: true,
                sort: SortBy::Found,
                font_size: 13.0,
                striped: true,
                highlight: true,
                trim_ws: true,
                compact: false,
                dark: true,
            },
            editor_cmd: "code --goto \"{path}:{line}:{col}\"".into(),
            mule_mode: true,
            repos: vec![],
            repo_text: String::new(),
            cats: [true, true, true, true, false, false, false, false],
            mask: true,
            active_insight: None,
            role_filter: 0,
            index: Arc::new(Vec::new()),
            view: View::Table,
            matrix: vec![],
            menvs: vec![],
            only_diff: false,
            hits: vec![],
            rows: vec![],
            file_count: 0,
            dirty: false,
            filter: String::new(),
            repo_filter: None,
            repo_counts: vec![],
            value_counts: vec![],
            distinct_values: 0,
            summary: vec![],
            rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            running: false,
            started: Instant::now(),
            elapsed: Duration::ZERO,
            error: None,
            truncated: false,
            searched: false,
            lucky: false,
            show_opts: false,
            tab: 1,
            export_kind: ExportKind::Markdown,
            selected: None,
            focus_search: true,
        };
        let disabled = app.load_settings();
        app.refresh_repos();
        for r in &mut app.repos {
            if disabled.contains(&r.name) {
                r.enabled = false;
            }
        }
        cc.egui_ctx.set_visuals(if app.f.dark {
            Visuals::dark()
        } else {
            Visuals::light()
        });
        app
    }

    // ───── settings ─────

    fn load_settings(&mut self) -> HashSet<String> {
        let mut disabled = HashSet::new();
        let Some(p) = settings_path() else { return disabled };
        let Ok(text) = std::fs::read_to_string(p) else { return disabled };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { return disabled };
        if let Some(s) = v["root"].as_str() {
            self.o.root = s.into();
        }
        if let Some(s) = v["rg"].as_str() {
            self.o.rg = s.into();
        }
        if let Some(s) = v["editor"].as_str() {
            self.editor_cmd = s.into();
        }
        if let Some(b) = v["mule"].as_bool() {
            self.mule_mode = b;
        }
        if let Some(b) = v["mask"].as_bool() {
            self.mask = b;
        }
        if let Some(b) = v["dark"].as_bool() {
            self.f.dark = b;
        }
        if let Some(a) = v["cats"].as_array() {
            for (i, x) in a.iter().enumerate().take(8) {
                if let Some(b) = x.as_bool() {
                    self.cats[i] = b;
                }
            }
        }
        if let Some(a) = v["disabled_repos"].as_array() {
            disabled = a.iter().filter_map(|x| x.as_str().map(String::from)).collect();
        }
        disabled
    }

    fn save_settings(&self) {
        let Some(p) = settings_path() else { return };
        let v = json!({
            "root": self.o.root,
            "rg": self.o.rg,
            "editor": self.editor_cmd,
            "mule": self.mule_mode,
            "mask": self.mask,
            "dark": self.f.dark,
            "cats": self.cats.to_vec(),
            "disabled_repos": self.repos.iter().filter(|r| !r.enabled).map(|r| r.name.clone()).collect::<Vec<_>>(),
        });
        let _ = std::fs::write(p, serde_json::to_string_pretty(&v).unwrap_or_default());
    }

    // ───── repos / index ─────

    fn refresh_repos(&mut self) {
        let old: HashMap<String, bool> =
            self.repos.iter().map(|r| (r.name.clone(), r.enabled)).collect();
        let mut new = mule::detect_repos(&self.o.root);
        for r in &mut new {
            if let Some(&e) = old.get(&r.name) {
                r.enabled = e;
            }
        }
        self.repos = new;
    }

    fn enabled_repos(&self) -> Vec<(String, String)> {
        if self.mule_mode {
            self.repos
                .iter()
                .filter(|r| r.enabled)
                .map(|r| (r.name.clone(), r.path.clone()))
                .collect()
        } else {
            vec![]
        }
    }

    fn refresh_index(&mut self) {
        let repos = self.enabled_repos();
        self.index = Arc::new(mule::build_index(&repos));
        self.dirty = true;
    }

    fn open_matrix(&mut self) {
        self.searched = true;
        self.view = View::Matrix;
        self.refresh_index();
    }

    // ───── search ─────

    fn run_insight(&mut self, i: usize, ctx: &egui::Context) {
        self.o.query = INSIGHTS[i].pattern.to_string();
        self.active_insight = Some(i);
        self.start_search(ctx);
    }

    fn start_search(&mut self, ctx: &egui::Context) {
        if self.o.query.trim().is_empty() {
            return;
        }
        let insight = if self.mule_mode {
            self.active_insight.filter(|&i| INSIGHTS[i].pattern == self.o.query)
        } else {
            None
        };
        self.active_insight = insight;
        self.save_settings();

        self.cancel.store(true, Ordering::Relaxed); // stop previous
        self.cancel = Arc::new(AtomicBool::new(false));
        self.hits.clear();
        self.rows.clear();
        self.file_count = 0;
        self.selected = None;
        self.error = None;
        self.truncated = false;
        self.summary.clear();
        self.repo_filter = None;
        self.filter.clear();
        self.view = View::Table;
        self.searched = true;
        self.started = Instant::now();

        let (paths, repos): (Vec<String>, Vec<(String, String)>) = if self.mule_mode {
            let en = self.enabled_repos();
            if en.is_empty() {
                self.error = Some("No repositories selected. Open Options → Scope and tick at least one.".into());
                self.running = false;
                return;
            }
            (en.iter().map(|(_, p)| p.clone()).collect(), en)
        } else {
            (vec![self.o.root.clone()], vec![])
        };

        let mut globs: Vec<String> = vec![];
        if self.mule_mode {
            let cats: Vec<Cat> = match insight {
                Some(i) => INSIGHTS[i].cats.to_vec(),
                None => Cat::ALL
                    .iter()
                    .copied()
                    .filter(|c| self.cats[*c as usize])
                    .collect(),
            };
            for c in cats {
                globs.extend(c.globs().iter().map(|s| s.to_string()));
            }
        }
        globs.extend(
            self.o
                .globs
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|s| !s.is_empty())
                .map(String::from),
        );
        if self.mule_mode {
            // exclusions last so they win
            globs.extend(["!**/target/**", "!**/.mule/**", "!**/node_modules/**"].map(String::from));
        }

        self.running = true;
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let job = Job {
            o: self.o.clone(),
            paths,
            repos,
            globs,
            insight,
            mask: self.mask,
            mule: self.mule_mode,
        };
        let (c, cancel) = (ctx.clone(), self.cancel.clone());
        std::thread::spawn(move || run_search(job, tx, c, cancel));
    }

    fn poll(&mut self) {
        let (new, fin, idx) = {
            let Some(rx) = &self.rx else { return };
            let mut new = Vec::new();
            let mut fin = None;
            let mut idx = None;
            while let Ok(m) = rx.try_recv() {
                match m {
                    Msg::Hit(h) => new.push(h),
                    Msg::Index(i) => idx = Some(i),
                    Msg::Done {
                        elapsed,
                        error,
                        truncated,
                        summary,
                    } => {
                        fin = Some((elapsed, error, truncated, summary));
                        break;
                    }
                }
            }
            (new, fin, idx)
        };
        if let Some(i) = idx {
            self.index = i;
            self.dirty = true;
        }
        if !new.is_empty() {
            let first_idx = self.hits.len();
            self.hits.extend(new);
            self.dirty = true;
            if self.lucky {
                self.lucky = false;
                self.open_hit(first_idx);
            }
        }
        if let Some((elapsed, error, truncated, summary)) = fin {
            self.running = false;
            self.elapsed = elapsed;
            self.error = error;
            self.truncated = truncated;
            self.summary = summary;
            self.rx = None;
        }
    }

    fn rebuild(&mut self) {
        self.dirty = false;
        let q = self.filter.to_lowercase();
        let hits = &self.hits;
        let base: Vec<usize> = (0..hits.len())
            .filter(|&i| {
                let h = &hits[i];
                q.is_empty()
                    || h.path.to_lowercase().contains(&q)
                    || h.text.to_lowercase().contains(&q)
                    || h.value.to_lowercase().contains(&q)
                    || h.info.to_lowercase().contains(&q)
                    || h.flow.to_lowercase().contains(&q)
                    || h.repo.to_lowercase().contains(&q)
            })
            .collect();

        // repo chips are counted before the repo filter so you can switch repos
        let mut rc: HashMap<&str, usize> = HashMap::new();
        for &i in &base {
            if !hits[i].repo.is_empty() {
                *rc.entry(hits[i].repo.as_str()).or_default() += 1;
            }
        }
        let mut repo_counts: Vec<(String, usize)> =
            rc.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        repo_counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

        let mut rows: Vec<usize> = match &self.repo_filter {
            Some(r) => base.into_iter().filter(|&i| &hits[i].repo == r).collect(),
            None => base,
        };

        let mut vc: HashMap<&str, usize> = HashMap::new();
        for &i in &rows {
            if !hits[i].value.is_empty() {
                *vc.entry(hits[i].value.as_str()).or_default() += 1;
            }
        }
        let distinct = vc.len();
        let mut value_counts: Vec<(String, usize)> =
            vc.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        value_counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        value_counts.truncate(12);

        match self.f.sort {
            SortBy::Found => {}
            SortBy::Repo => rows.sort_by(|&a, &b| {
                hits[a]
                    .repo
                    .cmp(&hits[b].repo)
                    .then(hits[a].path.cmp(&hits[b].path))
                    .then(hits[a].line.cmp(&hits[b].line))
            }),
            SortBy::Path => rows.sort_by(|&a, &b| {
                hits[a]
                    .path
                    .cmp(&hits[b].path)
                    .then(hits[a].line.cmp(&hits[b].line))
            }),
            SortBy::Value => rows.sort_by(|&a, &b| {
                hits[a]
                    .value
                    .to_lowercase()
                    .cmp(&hits[b].value.to_lowercase())
                    .then(hits[a].path.cmp(&hits[b].path))
            }),
            SortBy::MostMatches => {
                let mut counts: HashMap<&str, usize> = HashMap::new();
                for &i in &rows {
                    *counts.entry(hits[i].path.as_str()).or_default() += 1;
                }
                rows.sort_by(|&a, &b| {
                    counts[hits[b].path.as_str()]
                        .cmp(&counts[hits[a].path.as_str()])
                        .then(hits[a].path.cmp(&hits[b].path))
                        .then(hits[a].line.cmp(&hits[b].line))
                });
            }
        }
        self.file_count = rows
            .iter()
            .map(|&i| hits[i].path.as_str())
            .collect::<HashSet<_>>()
            .len();
        self.rows = rows;
        self.repo_counts = repo_counts;
        self.value_counts = value_counts;
        self.distinct_values = distinct;
    }

    fn rebuild_matrix(&mut self) {
        let q = self.filter.to_lowercase();
        let mut envs: Vec<String> = self
            .index
            .iter()
            .flat_map(|r| r.files.iter().map(|f| f.env.clone()))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        envs.sort_by(|a, b| mule::env_rank(a).cmp(&mule::env_rank(b)).then(a.cmp(b)));

        let mut rows = vec![];
        for rp in self.index.iter() {
            if let Some(rf) = &self.repo_filter {
                if &rp.repo != rf {
                    continue;
                }
            }
            let mut keys: BTreeMap<&str, Vec<Option<String>>> = BTreeMap::new();
            for f in &rp.files {
                let ci = envs.iter().position(|e| *e == f.env).unwrap_or(0);
                for (k, v) in &f.props {
                    keys.entry(k.as_str())
                        .or_insert_with(|| vec![None; envs.len()])[ci] =
                        Some(mule::display_value(k, v, self.mask));
                }
            }
            let nenv = rp.files.iter().map(|f| &f.env).collect::<HashSet<_>>().len();
            for (k, vals) in keys {
                if !q.is_empty()
                    && !(k.to_lowercase().contains(&q)
                        || vals.iter().flatten().any(|v| v.to_lowercase().contains(&q)))
                {
                    continue;
                }
                let present: Vec<&String> = vals.iter().flatten().collect();
                let distinct: HashSet<&String> = present.iter().copied().collect();
                let differs = distinct.len() > 1 || (!present.is_empty() && present.len() < nenv);
                if self.only_diff && !differs {
                    continue;
                }
                rows.push(MRow {
                    repo: rp.repo.clone(),
                    key: k.to_string(),
                    vals,
                    differs,
                });
            }
        }
        self.menvs = envs;
        self.matrix = rows;
    }

    // ───── actions ─────

    fn open_hit(&self, i: usize) {
        let h = &self.hits[i];
        let cmd = self
            .editor_cmd
            .replace("{path}", &abs_path(&h.path))
            .replace("{line}", &h.line.to_string())
            .replace("{col}", &h.col.to_string());
        shell(&cmd);
    }

    fn apply(&mut self, ctx: &egui::Context, a: Act) {
        match a {
            Act::Open(i) => self.open_hit(i),
            Act::Folder(i) => shell(&format!("explorer /select,\"{}\"", abs_path(&self.hits[i].path))),
            Act::CopyPath(i) => ctx.copy_text(abs_path(&self.hits[i].path)),
            Act::CopyLoc(i) => {
                let h = &self.hits[i];
                ctx.copy_text(format!("{}:{}:{}", abs_path(&h.path), h.line, h.col));
            }
            Act::CopyText(i) => ctx.copy_text(self.hits[i].text.trim().to_string()),
            Act::CopyValue(i) => ctx.copy_text(self.hits[i].value.clone()),
            Act::Filter(s) => {
                self.filter = s;
                self.dirty = true;
            }
        }
    }

    fn export(&self) -> String {
        if self.mule_mode && self.view == View::Matrix {
            let mut header = vec!["repo".to_string(), "key".to_string()];
            header.extend(self.menvs.iter().cloned());
            let rows: Vec<Vec<String>> = self
                .matrix
                .iter()
                .map(|r| {
                    let mut v = vec![r.repo.clone(), r.key.clone()];
                    v.extend(r.vals.iter().map(|x| x.clone().unwrap_or_default()));
                    v
                })
                .collect();
            return render_table(&header, &rows, self.export_kind);
        }
        let m = self.mule_mode;
        let mut header: Vec<String> = vec![];
        if m {
            header.push("repo".into());
        }
        header.extend(["file", "line", "column"].map(String::from));
        if m {
            header.extend(["flow", "value", "info"].map(String::from));
        }
        header.push("text".into());
        let rows: Vec<Vec<String>> = self
            .rows
            .iter()
            .map(|&i| {
                let h = &self.hits[i];
                let mut r = vec![];
                if m {
                    r.push(h.repo.clone());
                }
                r.push(display_path(h, &self.o.root, self.f.path_style));
                r.push(h.line.to_string());
                r.push(h.col.to_string());
                if m {
                    r.push(h.flow.clone());
                    r.push(h.value.clone());
                    r.push(h.info.clone());
                }
                r.push(h.text.trim().to_string());
                r
            })
            .collect();
        render_table(&header, &rows, self.export_kind)
    }

    // ───── UI pieces ─────

    fn search_box(&mut self, ui: &mut egui::Ui, width: f32) -> bool {
        let mut submit = false;
        let focus = std::mem::take(&mut self.focus_search);
        ui.scope(|ui| {
            let v = ui.visuals_mut();
            for w in [
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
            ] {
                w.corner_radius = CornerRadius::same(22);
            }
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.o.query)
                    .hint_text("Search code…  (regex supported)")
                    .desired_width(width)
                    .margin(Margin::symmetric(16, 10))
                    .font(FontId::proportional(18.0)),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                submit = true;
            }
            if focus {
                r.request_focus();
            }
        });
        submit
    }

    fn pick_root(&mut self) {
        if let Some(p) = rfd::FileDialog::new()
            .set_directory(&self.o.root)
            .pick_folder()
        {
            self.o.root = p.to_string_lossy().into_owned();
            self.refresh_repos();
        }
    }

    fn scope_ui(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.mule_mode, "MuleSoft mode (multi-repo, file scopes, insights)");
        if !self.mule_mode {
            ui.label(RichText::new("Plain mode searches the folder in the Search tab.").weak());
            return;
        }
        ui.add_space(4.0);
        ui.label("Workspace folder (contains your cloned repos, or is one)");
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.o.root).desired_width(150.0));
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.refresh_repos();
            }
            if ui.button("Browse…").clicked() {
                self.pick_root();
            }
            if ui.button("↻").on_hover_text("Rescan repositories").clicked() {
                self.refresh_repos();
            }
        });
        ui.add_space(4.0);
        let enabled = self.repos.iter().filter(|r| r.enabled).count();
        ui.label(RichText::new(format!("Repositories: {enabled} of {} selected", self.repos.len())).strong());
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.repo_text)
                    .hint_text("filter repos")
                    .desired_width(110.0),
            );
            let t = self.repo_text.to_lowercase();
            if ui.small_button("All").clicked() {
                for r in self.repos.iter_mut().filter(|r| r.name.to_lowercase().contains(&t)) {
                    r.enabled = true;
                }
            }
            if ui.small_button("None").clicked() {
                for r in self.repos.iter_mut().filter(|r| r.name.to_lowercase().contains(&t)) {
                    r.enabled = false;
                }
            }
        });
        let t = self.repo_text.to_lowercase();
        egui::ScrollArea::vertical()
            .id_salt("repo_list")
            .max_height(170.0)
            .show(ui, |ui| {
                for r in self.repos.iter_mut().filter(|r| r.name.to_lowercase().contains(&t)) {
                    ui.checkbox(&mut r.enabled, &r.name).on_hover_text(&r.path);
                }
            });
        ui.add_space(6.0);
        ui.label(RichText::new("Search in").strong());
        ui.horizontal(|ui| {
            if ui.small_button("Config only").clicked() {
                self.cats = [false; 8];
                self.cats[Cat::Config as usize] = true;
            }
            if ui.small_button("Flows only").clicked() {
                self.cats = [false; 8];
                self.cats[Cat::Flows as usize] = true;
            }
            if ui.small_button("Everything").clicked() {
                self.cats = [true; 8];
            }
        });
        for c in Cat::ALL {
            ui.checkbox(&mut self.cats[c as usize], c.label());
        }
        ui.label(RichText::new("Insights always use the file types they need.").weak().small());
        ui.add_space(4.0);
        ui.checkbox(&mut self.mask, "Mask secret values");
    }

    fn insights_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            ui.label("For:");
            ui.selectable_value(&mut self.role_filter, 0u8, "All");
            ui.selectable_value(&mut self.role_filter, mule::DEV, "Developer");
            ui.selectable_value(&mut self.role_filter, mule::TEST, "Tester");
            ui.selectable_value(&mut self.role_filter, mule::LEAD, "Integration lead");
        });
        ui.add_space(4.0);
        let mut run = None;
        for (i, ins) in INSIGHTS.iter().enumerate() {
            if self.role_filter != 0 && ins.roles & self.role_filter == 0 {
                continue;
            }
            ui.horizontal(|ui| {
                if ui.button("▶").on_hover_text("Run in the selected repos").clicked() {
                    run = Some(i);
                }
                ui.label(RichText::new(ins.name).strong())
                    .on_hover_text(ins.pattern);
                ui.label(RichText::new(mule::role_tags(ins.roles)).small().weak());
            });
            ui.label(RichText::new(ins.help).weak().small());
            ui.add_space(3.0);
        }
        if let Some(i) = run {
            self.run_insight(i, ctx);
        }
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.tab, 0, "Search");
            if true {
                ui.selectable_value(&mut self.tab, 1, "Scope");
                ui.selectable_value(&mut self.tab, 2, "⚡ Insights");
            }
            ui.selectable_value(&mut self.tab, 3, "Format");
            ui.selectable_value(&mut self.tab, 4, "Export");
        });
        ui.separator();
        match self.tab {
            0 => {
                if !self.mule_mode {
                    ui.label("Folder");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.o.root).desired_width(170.0));
                        if ui.button("Browse…").clicked() {
                            self.pick_root();
                        }
                    });
                    ui.add_space(4.0);
                }
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.o.case, CaseMode::Smart, "Smart case");
                    ui.selectable_value(&mut self.o.case, CaseMode::Sensitive, "Aa");
                    ui.selectable_value(&mut self.o.case, CaseMode::Insensitive, "aa");
                });
                ui.checkbox(&mut self.o.regex, "Regular expression");
                ui.checkbox(&mut self.o.word, "Whole word");
                ui.checkbox(&mut self.o.hidden, "Include hidden files");
                ui.checkbox(&mut self.o.no_ignore, "Ignore .gitignore rules");
                ui.add_space(4.0);
                ui.label(if self.mule_mode {
                    "Extra file globs (added to scope)"
                } else {
                    "File globs (comma separated)"
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.o.globs)
                        .hint_text("*.rs, !target/**")
                        .desired_width(f32::INFINITY),
                );
                ui.label("File types (rg --type-list)");
                ui.add(
                    egui::TextEdit::singleline(&mut self.o.file_type)
                        .hint_text("rust, py, js")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Max results (0 = ∞)");
                    ui.add(
                        egui::DragValue::new(&mut self.o.max_results)
                            .range(0..=1_000_000)
                            .speed(100),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Max per file (0 = ∞)");
                    ui.add(egui::DragValue::new(&mut self.o.max_per_file).range(0..=100_000));
                });
                ui.add_space(4.0);
                ui.label("ripgrep executable");
                ui.add(egui::TextEdit::singleline(&mut self.o.rg).desired_width(f32::INFINITY));
            }
            1 => self.scope_ui(ui),
            2 => {
                if self.mule_mode {
                    self.insights_ui(ui, ctx);
                } else {
                    ui.label("Turn on MuleSoft mode in the Scope tab to use insights.");
                }
            }
            3 => {
                let mut ch = false;
                ui.label(RichText::new("Columns").strong());
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.f.show_repo, "Repo");
                    ui.checkbox(&mut self.f.show_file, "File");
                    ui.checkbox(&mut self.f.show_line, "Line");
                    ui.checkbox(&mut self.f.show_col, "Col");
                    ui.checkbox(&mut self.f.show_flow, "Flow");
                    ui.checkbox(&mut self.f.show_value, "Value");
                    ui.checkbox(&mut self.f.show_info, "Info");
                });
                ui.label(RichText::new("Value/Info are always shown for insights.").weak().small());
                ui.add_space(4.0);
                ui.label(RichText::new("File path").strong());
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.f.path_style, PathStyle::Relative, "Relative");
                    ui.selectable_value(&mut self.f.path_style, PathStyle::FileName, "Name");
                    ui.selectable_value(&mut self.f.path_style, PathStyle::Full, "Full");
                });
                ui.checkbox(&mut self.f.group, "Group (repeat repo/file only once)");
                egui::ComboBox::from_label("Sort")
                    .selected_text(match self.f.sort {
                        SortBy::Found => "As found",
                        SortBy::Repo => "Repo, path, line",
                        SortBy::Path => "Path, line",
                        SortBy::MostMatches => "Most matches first",
                        SortBy::Value => "Value",
                    })
                    .show_ui(ui, |ui| {
                        ch |= ui.selectable_value(&mut self.f.sort, SortBy::Found, "As found").changed();
                        ch |= ui.selectable_value(&mut self.f.sort, SortBy::Repo, "Repo, path, line").changed();
                        ch |= ui.selectable_value(&mut self.f.sort, SortBy::Path, "Path, line").changed();
                        ch |= ui
                            .selectable_value(&mut self.f.sort, SortBy::MostMatches, "Most matches first")
                            .changed();
                        ch |= ui.selectable_value(&mut self.f.sort, SortBy::Value, "Value").changed();
                    });
                ui.add_space(4.0);
                ui.label(RichText::new("Appearance").strong());
                ui.add(egui::Slider::new(&mut self.f.font_size, 10.0..=22.0).text("Font"));
                ui.checkbox(&mut self.f.striped, "Striped rows");
                ui.checkbox(&mut self.f.compact, "Compact rows");
                ui.checkbox(&mut self.f.highlight, "Highlight matches");
                ui.checkbox(&mut self.f.trim_ws, "Trim leading whitespace");
                if ui.checkbox(&mut self.f.dark, "Dark mode").changed() {
                    ui.ctx().set_visuals(if self.f.dark {
                        Visuals::dark()
                    } else {
                        Visuals::light()
                    });
                }
                ui.add_space(4.0);
                ui.label(RichText::new("Open in editor").strong());
                ui.add(egui::TextEdit::singleline(&mut self.editor_cmd).desired_width(f32::INFINITY));
                ui.label(RichText::new("placeholders: {path} {line} {col}").weak().small());
                if ch {
                    self.dirty = true;
                }
            }
            _ => {
                egui::ComboBox::from_label("Format")
                    .selected_text(match self.export_kind {
                        ExportKind::Markdown => "Markdown table",
                        ExportKind::Csv => "CSV",
                        ExportKind::Tsv => "TSV",
                        ExportKind::Json => "JSON",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.export_kind, ExportKind::Markdown, "Markdown table");
                        ui.selectable_value(&mut self.export_kind, ExportKind::Csv, "CSV");
                        ui.selectable_value(&mut self.export_kind, ExportKind::Tsv, "TSV");
                        ui.selectable_value(&mut self.export_kind, ExportKind::Json, "JSON");
                    });
                let what = if self.mule_mode && self.view == View::Matrix {
                    format!("{} environment-matrix rows", self.matrix.len())
                } else {
                    format!("{} visible result rows", self.rows.len())
                };
                ui.label(what);
                ui.horizontal(|ui| {
                    if ui.button("📋 Copy").clicked() {
                        ui.ctx().copy_text(self.export());
                    }
                    if ui.button("💾 Save…").clicked() {
                        let ext = match self.export_kind {
                            ExportKind::Markdown => "md",
                            ExportKind::Csv => "csv",
                            ExportKind::Tsv => "tsv",
                            ExportKind::Json => "json",
                        };
                        if let Some(p) = rfd::FileDialog::new()
                            .set_file_name(format!("results.{ext}"))
                            .save_file()
                        {
                            let _ = std::fs::write(p, self.export());
                        }
                    }
                });
            }
        }
    }

    fn home_view(&mut self, ctx: &egui::Context) {
        let mut go = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    let top = if self.mule_mode {
                        30.0
                    } else {
                        ctx.screen_rect().height() * 0.16
                    };
                    ui.add_space(top);
                    logo(ui, 72.0);
                    ui.label(
                        RichText::new(if self.mule_mode {
                            "search your Mule repos, configs and flows"
                        } else {
                            "search your code, powered by ripgrep"
                        })
                        .weak(),
                    );
                    ui.add_space(24.0);
                    let w = (ui.available_width() - 40.0).clamp(240.0, 640.0);
                    if self.search_box(ui, w) {
                        go = true;
                    }
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        let btns = if self.mule_mode { 470.0 } else { 260.0 };
                        ui.add_space(((ui.available_width() - btns) / 2.0).max(0.0));
                        if ui.button("  Search Code  ").clicked() {
                            go = true;
                        }
                        if ui.button("  I'm Feeling Lucky  ").clicked() {
                            self.lucky = true;
                            go = true;
                        }
                        if self.mule_mode && ui.button("  Compare environments  ").clicked() {
                            self.open_matrix();
                        }
                    });
                    ui.add_space(14.0);
                    let enabled = self.repos.iter().filter(|r| r.enabled).count();
                    ui.label(
                        RichText::new(if self.mule_mode {
                            format!("📁 {}  ·  {enabled}/{} repos", self.o.root, self.repos.len())
                        } else {
                            format!("📁 {}", self.o.root)
                        })
                        .weak(),
                    );
                    ui.horizontal(|ui| {
                        ui.add_space(((ui.available_width() - 190.0) / 2.0).max(0.0));
                        if ui.small_button("Change folder").clicked() {
                            self.pick_root();
                        }
                        if ui.small_button("⚙ Options").clicked() {
                            self.show_opts = !self.show_opts;
                        }
                    });
                    if self.show_opts {
                        ui.add_space(8.0);
                        ui.group(|ui| {
                            ui.set_max_width(360.0);
                            ui.set_min_width(320.0);
                            self.options_ui(ui, ctx);
                        });
                    }
                    if self.mule_mode {
                        ui.add_space(20.0);
                        let col = (ui.available_width() - 40.0).clamp(280.0, 720.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(col, 0.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.separator();
                                ui.label(RichText::new("⚡ Quick insights").size(16.0).strong());
                                ui.label(
                                    RichText::new("One-click answers across the selected repos")
                                        .weak(),
                                );
                                ui.add_space(6.0);
                                self.insights_ui(ui, ctx);
                            },
                        );
                        ui.add_space(30.0);
                    }
                });
            });
        });
        if go {
            self.start_search(ctx);
        }
    }

    fn results_view(&mut self, ctx: &egui::Context) {
        let mut go = false;
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if logo(ui, 26.0).clicked() {
                    self.searched = false;
                    self.focus_search = true;
                }
                ui.add_space(12.0);
                let w = (ui.available_width() - 300.0).clamp(200.0, 640.0);
                if self.search_box(ui, w) {
                    go = true;
                }
                if ui.button("🔍 Search").clicked() {
                    go = true;
                }
                if self.running && ui.button("⏹ Stop").clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                }
                if self.mule_mode && ui.button("⚡").on_hover_text("Insights").clicked() {
                    self.show_opts = true;
                    self.tab = 2;
                }
                if ui.selectable_label(self.show_opts, "⚙").on_hover_text("Options").clicked() {
                    self.show_opts = !self.show_opts;
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                if let (Some(i), View::Table) = (self.active_insight, self.view) {
                    ui.label(RichText::new(format!("⚡ {}", INSIGHTS[i].name)).strong());
                    ui.separator();
                }
                if self.view == View::Matrix {
                    ui.label(
                        RichText::new(format!(
                            "{} keys · {} environments",
                            self.matrix.len(),
                            self.menvs.len()
                        ))
                        .weak(),
                    );
                } else if self.running {
                    ui.spinner();
                    ui.label(format!(
                        "Searching… {} matches ({:.1}s)",
                        self.hits.len(),
                        self.started.elapsed().as_secs_f32()
                    ));
                } else {
                    let mut s = format!(
                        "About {} results in {} files ({:.0} ms)",
                        self.rows.len(),
                        self.file_count,
                        self.elapsed.as_secs_f64() * 1000.0
                    );
                    if self.truncated {
                        s += " — limited by Max results";
                    }
                    ui.label(RichText::new(s).weak());
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.filter)
                                .hint_text(if self.view == View::Matrix {
                                    "Filter keys / values"
                                } else {
                                    "Filter within results"
                                })
                                .desired_width(200.0),
                        )
                        .changed()
                    {
                        self.dirty = true;
                    }
                });
            });
            ui.add_space(6.0);
        });

        if self.show_opts {
            egui::SidePanel::right("opts")
                .default_width(300.0)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| self.options_ui(ui, ctx));
                });
        }

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            let t = match (self.view, self.selected) {
                (View::Table, Some(i)) if i < self.hits.len() => {
                    let h = &self.hits[i];
                    format!("{}:{}:{}", abs_path(&h.path), h.line, h.col)
                }
                (View::Matrix, _) => "Orange cells differ between environments".into(),
                _ => "Double-click a row to open it · right-click for more".into(),
            };
            ui.label(RichText::new(t).weak().small());
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            if self.mule_mode {
                ui.horizontal(|ui| {
                    let mut sw = false;
                    sw |= ui.selectable_value(&mut self.view, View::Table, "Results").clicked();
                    sw |= ui
                        .selectable_value(&mut self.view, View::Matrix, "Environment matrix")
                        .clicked();
                    if sw {
                        if self.view == View::Matrix && self.index.is_empty() {
                            self.refresh_index();
                        }
                        self.dirty = true;
                    }
                });
                ui.add_space(2.0);
            }
            if self.mule_mode && self.view == View::Matrix {
                self.matrix_ui(ui);
            } else if let Some(e) = &self.error {
                ui.colored_label(Color32::from_rgb(234, 67, 53), e);
            } else if self.rows.is_empty() && !self.running {
                ui.add_space(30.0);
                ui.label(RichText::new(format!("No matches for “{}”", self.o.query)).size(18.0));
                ui.label("Tips: check repos/scope, loosen globs/types, or enable “Include hidden files”.");
            } else {
                self.summary_ui(ui);
                self.table_ui(ui, ctx);
            }
        });

        if go {
            self.start_search(ctx);
        }
    }

    fn summary_ui(&mut self, ui: &mut egui::Ui) {
        if self.active_insight.is_none() && self.repo_counts.len() < 2 && self.summary.is_empty() {
            return;
        }
        egui::CollapsingHeader::new("📊 Summary")
            .default_open(self.active_insight.is_some())
            .show(ui, |ui| {
                for l in &self.summary {
                    ui.label(l);
                }
                ui.label(
                    RichText::new(format!(
                        "{} results · {} repos · {} distinct values",
                        self.rows.len(),
                        self.repo_counts.len(),
                        self.distinct_values
                    ))
                    .weak(),
                );
                if self.repo_counts.len() > 1 {
                    let chips: Vec<(String, usize)> = self.repo_counts.iter().take(40).cloned().collect();
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Repos:");
                        for (n, c) in chips {
                            let sel = self.repo_filter.as_deref() == Some(n.as_str());
                            if ui.selectable_label(sel, format!("{n} ({c})")).clicked() {
                                self.repo_filter = if sel { None } else { Some(n) };
                                self.dirty = true;
                            }
                        }
                    });
                }
                if !self.value_counts.is_empty() {
                    let chips = self.value_counts.clone();
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Top values:");
                        for (v, c) in chips {
                            let short: String = v.chars().take(40).collect();
                            if ui.small_button(format!("{short} ({c})")).on_hover_text(&v).clicked() {
                                self.filter = v;
                                self.dirty = true;
                            }
                        }
                    });
                }
            });
    }

    fn visible_cols(&self) -> Vec<C> {
        let f = &self.f;
        let m = self.mule_mode;
        let ins = self.active_insight.is_some();
        let mut v = vec![];
        if m && f.show_repo {
            v.push(C::Repo);
        }
        if f.show_file {
            v.push(C::File);
        }
        if f.show_line {
            v.push(C::Line);
        }
        if f.show_col {
            v.push(C::Col);
        }
        if m && f.show_flow {
            v.push(C::Flow);
        }
        if ins || f.show_value {
            v.push(C::Value);
        }
        if ins || f.show_info {
            v.push(C::Info);
        }
        v.push(C::Match);
        v
    }

    fn table_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let f = self.f;
        let cols = self.visible_cols();
        let row_h = f.font_size * if f.compact { 1.3 } else { 1.8 };
        let dark = ui.visuals().dark_mode;
        let link = if dark {
            Color32::from_rgb(138, 180, 248)
        } else {
            Color32::from_rgb(26, 13, 171)
        };
        let weak = ui.visuals().weak_text_color();
        let warn = Color32::from_rgb(240, 150, 40);
        let repo_col = if dark {
            Color32::from_rgb(129, 201, 149)
        } else {
            Color32::from_rgb(24, 128, 56)
        };

        let mut tb = TableBuilder::new(ui)
            .striped(f.striped)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .min_scrolled_height(0.0);
        for c in &cols {
            tb = tb.column(match c {
                C::Repo => Column::initial(130.0).at_least(40.0).clip(true),
                C::File => Column::initial(260.0).at_least(60.0).clip(true),
                C::Line => Column::initial(52.0).at_least(30.0).clip(true),
                C::Col => Column::initial(40.0).at_least(26.0).clip(true),
                C::Flow => Column::initial(170.0).at_least(50.0).clip(true),
                C::Value => Column::initial(200.0).at_least(50.0).clip(true),
                C::Info => Column::initial(260.0).at_least(50.0).clip(true),
                C::Match => Column::remainder().at_least(120.0).clip(true),
            });
        }

        let mut sel = self.selected;
        let mut act: Option<Act> = None;
        {
            let hits = &self.hits;
            let rows = &self.rows;
            let root = &self.o.root;

            tb.header(24.0, |mut h| {
                for c in &cols {
                    h.col(|ui| {
                        ui.strong(match c {
                            C::Repo => "Repo",
                            C::File => "File",
                            C::Line => "Line",
                            C::Col => "Col",
                            C::Flow => "Flow",
                            C::Value => "Value",
                            C::Info => "Info",
                            C::Match => "Match",
                        });
                    });
                }
            })
            .body(|body| {
                body.rows(row_h, rows.len(), |mut row| {
                    let idx = row.index();
                    let hi = rows[idx];
                    let hit = &hits[hi];
                    let prev = if idx > 0 { Some(&hits[rows[idx - 1]]) } else { None };
                    row.set_selected(sel == Some(hi));

                    for c in &cols {
                        row.col(|ui| match c {
                            C::Repo => {
                                if !f.group || prev.map_or(true, |p| p.repo != hit.repo) {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&hit.repo).color(repo_col).size(f.font_size),
                                        )
                                        .truncate(),
                                    );
                                }
                            }
                            C::File => {
                                if !f.group || prev.map_or(true, |p| p.path != hit.path) {
                                    let d = display_path(hit, root, f.path_style);
                                    let mut job = LayoutJob::default();
                                    if !hit.kind.is_empty() {
                                        job.append(
                                            &format!("{} ", hit.kind),
                                            0.0,
                                            TextFormat::simple(FontId::monospace(f.font_size * 0.8), weak),
                                        );
                                    }
                                    job.append(
                                        &d,
                                        0.0,
                                        TextFormat::simple(FontId::proportional(f.font_size), link),
                                    );
                                    ui.add(egui::Label::new(job).truncate())
                                        .on_hover_text(&hit.path);
                                }
                            }
                            C::Line => {
                                ui.label(
                                    RichText::new(hit.line.to_string())
                                        .monospace()
                                        .size(f.font_size)
                                        .weak(),
                                );
                            }
                            C::Col => {
                                ui.label(
                                    RichText::new(hit.col.to_string())
                                        .monospace()
                                        .size(f.font_size)
                                        .weak(),
                                );
                            }
                            C::Flow => {
                                ui.add(
                                    egui::Label::new(RichText::new(&hit.flow).size(f.font_size)).truncate(),
                                )
                                .on_hover_text(&hit.flow);
                            }
                            C::Value => {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&hit.value).monospace().strong().size(f.font_size),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&hit.value);
                            }
                            C::Info => {
                                let mut t = RichText::new(&hit.info).size(f.font_size);
                                if hit.info.contains('⚠') {
                                    t = t.color(warn);
                                }
                                ui.add(egui::Label::new(t).truncate()).on_hover_text(&hit.info);
                            }
                            C::Match => {
                                ui.add(egui::Label::new(highlight_job(hit, &f, dark)).truncate());
                            }
                        });
                    }

                    let resp = row.response();
                    if resp.clicked() {
                        sel = Some(hi);
                    }
                    if resp.double_clicked() {
                        act = Some(Act::Open(hi));
                    }
                    resp.context_menu(|ui| {
                        if ui.button("Open in editor").clicked() {
                            act = Some(Act::Open(hi));
                            ui.close_menu();
                        }
                        if ui.button("Show in Explorer").clicked() {
                            act = Some(Act::Folder(hi));
                            ui.close_menu();
                        }
                        if !hit.value.is_empty() {
                            ui.separator();
                            if ui.button("Filter results by this value").clicked() {
                                act = Some(Act::Filter(hit.value.clone()));
                                ui.close_menu();
                            }
                            if ui.button("Copy value").clicked() {
                                act = Some(Act::CopyValue(hi));
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        if ui.button("Copy path").clicked() {
                            act = Some(Act::CopyPath(hi));
                            ui.close_menu();
                        }
                        if ui.button("Copy path:line:col").clicked() {
                            act = Some(Act::CopyLoc(hi));
                            ui.close_menu();
                        }
                        if ui.button("Copy line text").clicked() {
                            act = Some(Act::CopyText(hi));
                            ui.close_menu();
                        }
                    });
                });
            });
        }
        self.selected = sel;
        if let Some(a) = act {
            self.apply(ctx, a);
        }
    }

    fn matrix_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui
                .checkbox(&mut self.only_diff, "Only keys that differ between environments")
                .changed()
            {
                self.dirty = true;
            }
            if ui.button("↻ Reload config files").clicked() {
                self.refresh_index();
            }
            ui.label(
                RichText::new("Compares src/main/resources yaml/properties; type in the filter box to narrow, e.g. “cron”, “timeout”, “host”.")
                    .weak()
                    .small(),
            );
        });
        if self.menvs.is_empty() {
            ui.add_space(20.0);
            ui.label("No .yaml / .yml / .properties files found under src/main/resources in the selected repos.");
            return;
        }
        let f = self.f;
        let row_h = f.font_size * if f.compact { 1.3 } else { 1.8 };
        let tint = Color32::from_rgba_unmultiplied(255, 170, 0, 34);
        let envs = self.menvs.clone();
        let rows = &self.matrix;
        egui::ScrollArea::horizontal()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut tb = TableBuilder::new(ui)
                    .striped(f.striped)
                    .resizable(true)
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .min_scrolled_height(0.0)
                    .column(Column::initial(130.0).at_least(40.0).clip(true))
                    .column(Column::initial(280.0).at_least(60.0).clip(true));
                for _ in &envs {
                    tb = tb.column(Column::initial(180.0).at_least(60.0).clip(true));
                }
                tb.header(24.0, |mut h| {
                    h.col(|ui| {
                        ui.strong("Repo");
                    });
                    h.col(|ui| {
                        ui.strong("Key");
                    });
                    for e in &envs {
                        h.col(|ui| {
                            ui.strong(e);
                        });
                    }
                })
                .body(|body| {
                    body.rows(row_h, rows.len(), |mut row| {
                        let idx = row.index();
                        let r = &rows[idx];
                        row.col(|ui| {
                            if idx == 0 || rows[idx - 1].repo != r.repo {
                                ui.label(RichText::new(&r.repo).strong());
                            }
                        });
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&r.key).monospace().size(f.font_size))
                                    .truncate(),
                            );
                        });
                        for v in &r.vals {
                            row.col(|ui| {
                                if r.differs {
                                    ui.painter().rect_filled(ui.max_rect(), CornerRadius::ZERO, tint);
                                }
                                match v {
                                    Some(s) => {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(s).monospace().size(f.font_size),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(s);
                                    }
                                    None => {
                                        ui.label(RichText::new("—").weak());
                                    }
                                }
                            });
                        }
                    });
                });
            });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
        if self.dirty {
            self.rebuild();
            if self.view == View::Matrix {
                self.rebuild_matrix();
            }
        }
        if self.running {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if self.searched {
            self.results_view(ctx);
        } else {
            self.home_view(ctx);
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1250.0, 760.0])
            .with_title("Grepple"),
        ..Default::default()
    };
    eframe::run_native(
        "Grepple",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
