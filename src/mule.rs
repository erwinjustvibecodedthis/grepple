//! MuleSoft mode: repo discovery, file-category scopes, one-click "insights",
//! property index (yaml/.properties) with placeholder resolution, cron analysis.

use crate::Hit;
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const DEV: u8 = 1;
pub const TEST: u8 = 2;
pub const LEAD: u8 = 4;

// ───────────────────────────── repos ─────────────────────────────

#[derive(Clone)]
pub struct Repo {
    pub name: String,
    pub path: String,
    pub enabled: bool,
}

fn is_repo(p: &Path) -> bool {
    p.join(".git").exists() || p.join("pom.xml").exists() || p.join("mule-artifact.json").exists()
}

fn abs(p: &Path) -> String {
    std::path::absolute(p)
        .map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_else(|_| p.to_string_lossy().into_owned())
}

fn skip_dir(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "target")
}

/// `root` is either a single repo, or a folder containing repos (up to 2 levels deep).
pub fn detect_repos(root: &str) -> Vec<Repo> {
    let rootp = Path::new(root);
    let name_of = |p: &Path| {
        p.file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.to_string())
    };
    if is_repo(rootp) {
        return vec![Repo { name: name_of(rootp), path: abs(rootp), enabled: true }];
    }
    let mut out = vec![];
    if let Ok(rd) = fs::read_dir(rootp) {
        for e in rd.flatten() {
            let p = e.path();
            let n = e.file_name().to_string_lossy().into_owned();
            if !p.is_dir() || skip_dir(&n) {
                continue;
            }
            if is_repo(&p) {
                out.push(Repo { name: n, path: abs(&p), enabled: true });
            } else if let Ok(rd2) = fs::read_dir(&p) {
                for e2 in rd2.flatten() {
                    let p2 = e2.path();
                    let n2 = e2.file_name().to_string_lossy().into_owned();
                    if p2.is_dir() && !skip_dir(&n2) && is_repo(&p2) {
                        out.push(Repo { name: format!("{n}/{n2}"), path: abs(&p2), enabled: true });
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    if out.is_empty() {
        out.push(Repo { name: name_of(rootp), path: abs(rootp), enabled: true });
    }
    out
}

// ───────────────────────────── file categories ─────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Cat {
    Flows,
    MUnit,
    Config,
    DataWeave,
    Api,
    Pom,
    Logging,
    Descriptor,
}

impl Cat {
    pub const ALL: [Cat; 8] = [
        Cat::Flows,
        Cat::MUnit,
        Cat::Config,
        Cat::DataWeave,
        Cat::Api,
        Cat::Pom,
        Cat::Logging,
        Cat::Descriptor,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Cat::Flows => "Flows  (src/main/mule/*.xml)",
            Cat::MUnit => "MUnit tests  (src/test/munit)",
            Cat::Config => "Config  (.yaml .yml .properties)",
            Cat::DataWeave => "DataWeave  (.dwl)",
            Cat::Api => "API specs  (RAML / OAS)",
            Cat::Pom => "pom.xml",
            Cat::Logging => "log4j2*.xml",
            Cat::Descriptor => "mule-artifact.json",
        }
    }
    pub fn globs(self) -> &'static [&'static str] {
        match self {
            Cat::Flows => &["**/src/main/mule/**/*.xml"],
            Cat::MUnit => &["**/src/test/munit/**/*.xml"],
            Cat::Config => &[
                "**/src/main/resources/**/*.{yaml,yml,properties}",
                "**/src/test/resources/**/*.{yaml,yml,properties}",
            ],
            Cat::DataWeave => &["**/*.dwl"],
            Cat::Api => &["**/src/main/resources/api/**", "**/*.raml"],
            Cat::Pom => &["**/pom.xml"],
            Cat::Logging => &["**/log4j2*.xml"],
            Cat::Descriptor => &["**/mule-artifact.json"],
        }
    }
}

pub fn kind_of(path: &str) -> &'static str {
    let p = path.replace('\\', "/").to_lowercase();
    if p.ends_with("/pom.xml") || p == "pom.xml" {
        "pom"
    } else if p.ends_with("mule-artifact.json") {
        "desc"
    } else if p.contains("/src/test/munit/") {
        "munit"
    } else if p.ends_with(".dwl") {
        "dwl"
    } else if p.contains("log4j2") {
        "log"
    } else if p.contains("/src/main/resources/api/") || p.ends_with(".raml") {
        "api"
    } else if p.ends_with(".yaml") || p.ends_with(".yml") || p.ends_with(".properties") {
        "cfg"
    } else if p.contains("/src/main/mule/") && p.ends_with(".xml") {
        "flow"
    } else {
        ""
    }
}

// ───────────────────────────── insights ─────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Special {
    None,
    Scheduler,
    Placeholders,
    UndefinedPlaceholders,
    Secrets,
}

pub struct Insight {
    pub name: &'static str,
    pub roles: u8,
    pub help: &'static str,
    /// ripgrep regex (same engine syntax as Rust `regex`)
    pub pattern: &'static str,
    pub cats: &'static [Cat],
    /// regexes tried in order; first non-empty capture group becomes the "Value" column
    pub extract: &'static [&'static str],
    /// regex whose first capture group becomes the "Info" column
    pub info: &'static str,
    /// lines matching this are dropped
    pub skip: &'static str,
    pub special: Special,
}

pub fn role_tags(r: u8) -> String {
    let mut v = vec![];
    if r & DEV != 0 {
        v.push("DEV");
    }
    if r & TEST != 0 {
        v.push("QA");
    }
    if r & LEAD != 0 {
        v.push("LEAD");
    }
    v.join(" · ")
}

use Cat::*;

pub const INSIGHTS: &[Insight] = &[
    Insight {
        name: "Schedulers: cron & fixed-frequency",
        roles: DEV | TEST | LEAD,
        help: "Every scheduler in your flows, with ${placeholders} resolved per environment, plain-English meaning and estimated runs/day. Summary shows totals per env.",
        pattern: r#"(?i)<(?:cron|fixed-frequency)\b|\bcron[\w.\-]*["']?\s*[:=]"#,
        cats: &[Flows, Config],
        extract: &[
            r#"expression\s*=\s*"([^"]*)""#,
            r#"frequency\s*=\s*"([^"]*)""#,
            r#"(?i)cron[\w.\-]*["']?\s*[:=]\s*["']?([^"'\r\n#]+)"#,
        ],
        info: "",
        skip: "",
        special: Special::Scheduler,
    },
    Insight {
        name: "Placeholders ${…} resolved per environment",
        roles: DEV | TEST | LEAD,
        help: "Every ${key} used in flows/config and its value in each env file (dev, qa, prod…). Secrets are masked.",
        pattern: r"\$\{[^}]+\}",
        cats: &[Flows, Config],
        extract: &[r"\$\{([^}]+)\}"],
        info: "",
        skip: "",
        special: Special::Placeholders,
    },
    Insight {
        name: "Undefined / partially defined placeholders",
        roles: DEV | TEST,
        help: "${keys} that are missing in one or more env files (or everywhere). Classic cause of 'works in dev, fails in prod'.",
        pattern: r"\$\{[^}]+\}",
        cats: &[Flows, Config],
        extract: &[r"\$\{([^}]+)\}"],
        info: "",
        skip: "",
        special: Special::UndefinedPlaceholders,
    },
    Insight {
        name: "Flows & sub-flows inventory",
        roles: DEV | LEAD,
        help: "All flow / sub-flow names. Use the summary to see counts per repo.",
        pattern: r"<(?:flow|sub-flow)(?:\s|$)",
        cats: &[Flows],
        extract: &[r#"name\s*=\s*"([^"]+)""#],
        info: "",
        skip: "",
        special: Special::None,
    },
    Insight {
        name: "HTTP listeners (inbound endpoints)",
        roles: DEV | TEST | LEAD,
        help: "Exposed paths and allowed methods: the API surface of each app.",
        pattern: r"<http:listener(?:\s|$)",
        cats: &[Flows],
        extract: &[r#"path\s*=\s*"([^"]+)""#],
        info: r#"allowedMethods\s*=\s*"([^"]+)""#,
        skip: "",
        special: Special::None,
    },
    Insight {
        name: "HTTP requests (outbound calls)",
        roles: DEV | TEST | LEAD,
        help: "Downstream systems each app calls: url/path and method.",
        pattern: r"<http:request(?:\s|$)",
        cats: &[Flows],
        extract: &[r#"(?:url|path)\s*=\s*"([^"]+)""#],
        info: r#"method\s*=\s*"(\w+)""#,
        skip: "",
        special: Special::None,
    },
    Insight {
        name: "Connectors in use",
        roles: LEAD | DEV,
        help: "JMS, AMQP, SFTP, DB, Kafka, Salesforce, SAP… used per repo. 'Top values' in the summary gives the landscape at a glance.",
        pattern: r"<(?:http|jms|amqp|anypoint-mq|vm|kafka|sftp|ftp|ftps|file|s3|sqs|sns|salesforce|sap|email|imap|smtp|pop3|db|ws|sockets|mongo|redis|ldap|netsuite|workday|servicenow|slack|os|objectstore):[a-z][a-z\-]*",
        cats: &[Flows],
        extract: &[r"<([a-z\-]+):"],
        info: r"<[a-z\-]+:([a-z\-]+)",
        skip: "",
        special: Special::None,
    },
    Insight {
        name: "Database operations",
        roles: DEV | TEST,
        help: "select / insert / update / delete / stored-procedure with their config-ref.",
        pattern: r"<db:(?:select|insert|update|delete|stored-procedure|bulk-insert|bulk-update|bulk-delete|execute-script)(?:\s|$)",
        cats: &[Flows],
        extract: &[r"<db:([a-z\-]+)"],
        info: r#"config-ref\s*=\s*"([^"]+)""#,
        skip: "",
        special: Special::None,
    },
    Insight {
        name: "Loggers & log messages",
        roles: DEV | TEST,
        help: "Find the flow that writes a log line you saw in Anypoint Monitoring / Splunk.",
        pattern: r"<logger(?:\s|$)",
        cats: &[Flows],
        extract: &[r#"message\s*=\s*"([^"]*)""#],
        info: r#"level\s*=\s*"(\w+)""#,
        skip: "",
        special: Special::None,
    },
    Insight {
        name: "Error handlers",
        roles: DEV | TEST,
        help: "on-error-continue / on-error-propagate / raise-error with the error type they handle.",
        pattern: r"<(?:on-error-continue|on-error-propagate|raise-error)(?:\s|$)",
        cats: &[Flows],
        extract: &[r"<([a-z\-]+)"],
        info: r#"type\s*=\s*"([^"]+)""#,
        skip: "",
        special: Special::None,
    },
    Insight {
        name: "Hosts & ports",
        roles: DEV | LEAD,
        help: "host= / port= values in flows and config: find who talks to what, or clashing ports.",
        pattern: r#"(?i)\b(?:host|port)\b["']?\s*[:=]"#,
        cats: &[Flows, Config],
        extract: &[r#"(?i)\b(?:host|port)\b["']?\s*[:=]\s*["']?([^\s"'<>,;]+)"#],
        info: "",
        skip: "",
        special: Special::None,
    },
    Insight {
        name: "Timeouts & retries",
        roles: DEV | TEST,
        help: "Timeout, retry, reconnection and until-successful settings.",
        pattern: r"(?i)timeout|reconnect|retr(?:y|ies)|until-successful",
        cats: &[Flows, Config],
        extract: &[r#"(?i)\w*(?:timeout|retries|retry\w*|count)\w*["']?\s*[:=]\s*["']?([^\s"'<>,;]+)"#],
        info: r"(?i)(\w*timeout\w*|retr\w+|reconnect\w*|until-successful)",
        skip: "",
        special: Special::None,
    },
    Insight {
        name: "Hardcoded URLs & IPs",
        roles: DEV | LEAD,
        help: "URLs / IP addresses written directly in flows, DataWeave or config (XML namespace URLs are ignored).",
        pattern: r#"https?://[^\s"'<>$]+|\b\d{1,3}(?:\.\d{1,3}){3}\b"#,
        cats: &[Flows, Config, DataWeave, MUnit],
        extract: &[r#"(https?://[^\s"'<>$]+|\b\d{1,3}(?:\.\d{1,3}){3}\b)"#],
        info: "",
        skip: r"xmlns|schemaLocation|\.xsd|mulesoft\.org|w3\.org|oasis-open|json-schema\.org|maven\.apache",
        special: Special::None,
    },
    Insight {
        name: "Plain-text secrets",
        roles: DEV | LEAD,
        help: "password / secret / token / api-key set to a literal value (not ${…} and not ![encrypted]). Values are masked by default.",
        pattern: r#"(?i)(passw(?:or)?d|pwd|secret|token|api[-_.]?key|private[-_.]?key)["']?\s*[:=]\s*["']?[^\s"'$!<>]"#,
        cats: &[Flows, Config, Pom],
        extract: &[r"(?i)((?:\w|[-.])*(?:passw(?:or)?d|pwd|secret|token|api[-_.]?key|private[-_.]?key)(?:\w|[-.])*)"],
        info: "",
        skip: r#"(?i)(token|secret|key)[\w.\-]*["']?\s*[:=]\s*["']?https?://"#,
        special: Special::Secrets,
    },
    Insight {
        name: "MUnit tests",
        roles: TEST | DEV,
        help: "All MUnit test names and descriptions per repo.",
        pattern: r"<munit:test(?:\s|$)",
        cats: &[MUnit],
        extract: &[r#"name\s*=\s*"([^"]+)""#],
        info: r#"description\s*=\s*"([^"]*)""#,
        skip: "",
        special: Special::None,
    },
    Insight {
        name: "Ignored MUnit tests",
        roles: TEST | LEAD,
        help: "Tests switched off with ignore=\"true\".",
        pattern: r#"<munit:test\b[^>]*\bignore\s*=\s*"true""#,
        cats: &[MUnit],
        extract: &[r#"name\s*=\s*"([^"]+)""#],
        info: "",
        skip: "",
        special: Special::None,
    },
    Insight {
        name: "Mule runtime & plugin versions",
        roles: LEAD | DEV,
        help: "app.runtime, minMuleVersion, mule-maven-plugin and MUnit versions: spot repos on old runtimes.",
        pattern: r"app\.runtime|minMuleVersion|mule\.maven\.plugin\.version|munit\.version",
        cats: &[Pom, Descriptor],
        extract: &[r">\s*([^<\s]+)\s*</", r#""minMuleVersion"\s*:\s*"([^"]+)""#],
        info: r"(app\.runtime|minMuleVersion|mule\.maven\.plugin\.version|munit\.version)",
        skip: r"\$\{",
        special: Special::None,
    },
    Insight {
        name: "API autodiscovery / API IDs",
        roles: LEAD | DEV,
        help: "API Manager apiId / autodiscovery settings.",
        pattern: r"(?i)api-gateway:autodiscovery|\bapiId\b|\bapi\.id\b",
        cats: &[Flows, Config, Pom],
        extract: &[r#"(?i)(?:apiId|api\.id)["']?\s*[:=]\s*["']?([^\s"'<>]+)"#],
        info: "",
        skip: "",
        special: Special::None,
    },
    Insight {
        name: "Commented-out code",
        roles: DEV | LEAD,
        help: "<!-- <element …> --> leftovers in flows and MUnit.",
        pattern: r"<!--\s*<",
        cats: &[Flows, MUnit],
        extract: &[r"<!--\s*<([a-z\-:]+)"],
        info: "",
        skip: "",
        special: Special::None,
    },
    Insight {
        name: "TODO / FIXME / HACK",
        roles: DEV | LEAD,
        help: "Open work markers in flows, DataWeave, config and POMs.",
        pattern: r"(?i)\b(?:todo|fixme|hack)\b",
        cats: &[Flows, MUnit, Config, DataWeave, Pom],
        extract: &[r"(?i)\b(todo|fixme|hack)\b"],
        info: "",
        skip: "",
        special: Special::None,
    },
];

// ───────────────────────────── compiled insight ─────────────────────────────

const SECRET_MASK: &str = r#"(?i)((?:\w|[-.])*(?:passw(?:or)?d|pwd|secret|token|api[-_.]?key|private[-_.]?key)(?:\w|[-.])*["']?\s*[:=]\s*["']?)([^\s"'<>]+)"#;

pub struct Compiled {
    skip: Option<Regex>,
    extract: Vec<Regex>,
    info: Option<Regex>,
    pub ph: Regex,
    unit: Regex,
    mask: Regex,
}

impl Compiled {
    pub fn new(i: &Insight) -> Self {
        let rx = |s: &str| Regex::new(s).ok();
        Self {
            skip: if i.skip.is_empty() { None } else { rx(i.skip) },
            extract: i.extract.iter().filter_map(|s| rx(s)).collect(),
            info: if i.info.is_empty() { None } else { rx(i.info) },
            ph: Regex::new(r"\$\{([^}]+)\}").unwrap(),
            unit: Regex::new(r#"timeUnit\s*=\s*"(\w+)""#).unwrap(),
            mask: Regex::new(SECRET_MASK).unwrap(),
        }
    }
}

fn first_cap(res: &[Regex], s: &str) -> Option<String> {
    for re in res {
        if let Some(c) = re.captures(s) {
            for i in 1..c.len() {
                if let Some(m) = c.get(i) {
                    let t = m.as_str().trim();
                    if !t.is_empty() {
                        return Some(t.to_string());
                    }
                }
            }
        }
    }
    None
}

// ───────────────────────────── file cache (flow names, multi-line tags) ─────────────────────────────

struct FileInfo {
    lines: Vec<String>,
    flows: Vec<(u64, String)>,
}

/// rg emits matches grouped per file, so caching only the last file is enough.
pub struct FileCache {
    path: String,
    info: Option<FileInfo>,
    flow_re: Regex,
}

impl FileCache {
    pub fn new() -> Self {
        Self {
            path: String::new(),
            info: None,
            flow_re: Regex::new(
                r#"<(flow|sub-flow|munit:test)\s(?:[^>]*?\s)?name\s*=\s*"([^"]+)""#,
            )
            .unwrap(),
        }
    }

    fn ensure(&mut self, path: &str) {
        if self.path != path {
            self.path = path.to_string();
            self.info = load(path, &self.flow_re);
        }
    }

    /// name of the flow / sub-flow / munit test that contains `line`
    pub fn flow_at(&mut self, path: &str, line: u64) -> String {
        self.ensure(path);
        self.info
            .as_ref()
            .and_then(|i| i.flows.iter().rev().find(|(l, _)| *l <= line).map(|(_, n)| n.clone()))
            .unwrap_or_default()
    }

    /// the XML start tag that begins on `line`, joined across lines up to the first `>`
    pub fn element_text(&mut self, path: &str, line: u64) -> Option<String> {
        self.ensure(path);
        let i = self.info.as_ref()?;
        let start = (line as usize).checked_sub(1)?;
        let mut out = String::new();
        for l in i.lines.iter().skip(start).take(8) {
            out.push_str(l);
            out.push(' ');
            if l.contains('>') {
                break;
            }
        }
        Some(out)
    }
}

fn load(path: &str, flow_re: &Regex) -> Option<FileInfo> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() > 8_000_000 {
        return None;
    }
    let content = fs::read_to_string(path).ok()?;
    let mut flows = vec![];
    if path.to_ascii_lowercase().ends_with(".xml") {
        let (mut line, mut last) = (1u64, 0usize);
        for c in flow_re.captures_iter(&content) {
            let m = c.get(0).unwrap();
            line += content[last..m.start()].matches('\n').count() as u64;
            last = m.start();
            flows.push((line, c[2].to_string()));
        }
    }
    Some(FileInfo { lines: content.lines().map(String::from).collect(), flows })
}

// ───────────────────────────── property index ─────────────────────────────

pub struct PropFile {
    pub env: String,
    pub is_default: bool,
    pub props: BTreeMap<String, String>,
}

pub struct RepoProps {
    pub repo: String,
    pub files: Vec<PropFile>,
}

pub type Index = Vec<RepoProps>;

const DEFAULTS: [&str; 7] = ["config", "application", "app", "mule-app", "default", "global", "common"];

fn env_label(stem: &str) -> String {
    let s = stem.to_lowercase();
    for p in [
        "config-", "config.", "config_", "application-", "application_", "mule-app-", "mule-app.", "app-", "app_",
    ] {
        if let Some(r) = s.strip_prefix(p) {
            if !r.is_empty() {
                return r.to_string();
            }
        }
    }
    s
}

pub fn env_rank(l: &str) -> usize {
    if DEFAULTS.contains(&l) {
        return 0;
    }
    [
        "local", "dev", "develop", "sit", "int", "qa", "test", "uat", "stage", "stg", "staging", "preprod",
        "pre-prod", "prod", "production", "dr",
    ]
    .iter()
    .position(|x| *x == l)
    .map(|p| p + 1)
    .unwrap_or(40)
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 6 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_lowercase();
        if p.is_dir() {
            if name == "api" || name == "target" || name.starts_with('.') {
                continue;
            }
            walk(&p, depth + 1, out);
        } else if let Some(ext) = p.extension().and_then(|x| x.to_str()) {
            let ext = ext.to_ascii_lowercase();
            if matches!(ext.as_str(), "yaml" | "yml" | "properties") && !name.contains("log4j") {
                out.push(p);
            }
        }
    }
}

fn parse_properties(text: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with('!') {
            continue;
        }
        if let Some(i) = l.find(|c| c == '=' || c == ':') {
            m.insert(l[..i].trim().to_string(), l[i + 1..].trim().to_string());
        }
    }
    m
}

fn flatten(v: &serde_yaml::Value, prefix: &str, out: &mut BTreeMap<String, String>) {
    use serde_yaml::Value as Y;
    match v {
        Y::Mapping(m) => {
            for (k, v) in m {
                let ks = match k {
                    Y::String(s) => s.clone(),
                    other => serde_yaml::to_string(other).unwrap_or_default().trim().to_string(),
                };
                let p = if prefix.is_empty() { ks } else { format!("{prefix}.{ks}") };
                flatten(v, &p, out);
            }
        }
        Y::Sequence(s) => {
            for (i, v) in s.iter().enumerate() {
                flatten(v, &format!("{prefix}[{i}]"), out);
            }
        }
        Y::String(s) => {
            out.insert(prefix.to_string(), s.clone());
        }
        Y::Number(n) => {
            out.insert(prefix.to_string(), n.to_string());
        }
        Y::Bool(b) => {
            out.insert(prefix.to_string(), b.to_string());
        }
        Y::Null => {
            out.insert(prefix.to_string(), String::new());
        }
        Y::Tagged(t) => flatten(&t.value, prefix, out),
    }
}

fn parse_yaml(text: &str) -> Option<BTreeMap<String, String>> {
    let v: serde_yaml::Value = serde_yaml::from_str(text).ok()?;
    let mut m = BTreeMap::new();
    flatten(&v, "", &mut m);
    Some(m)
}

/// Reads every yaml/yml/properties under `<repo>/src/main/resources` (skipping /api).
pub fn build_index(repos: &[(String, String)]) -> Index {
    repos
        .iter()
        .map(|(name, path)| {
            let res = Path::new(path).join("src").join("main").join("resources");
            let mut found = vec![];
            walk(&res, 0, &mut found);
            found.sort();
            let mut files = vec![];
            for p in found {
                let Ok(text) = fs::read_to_string(&p) else { continue };
                let ext = p
                    .extension()
                    .and_then(|x| x.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let props = if ext == "properties" {
                    parse_properties(&text)
                } else {
                    parse_yaml(&text).unwrap_or_default()
                };
                let stem = p
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let env = env_label(&stem);
                let is_default = DEFAULTS.contains(&env.as_str());
                files.push(PropFile { env, is_default, props });
            }
            RepoProps { repo: name.clone(), files }
        })
        .collect()
}

pub fn is_secret_key(k: &str) -> bool {
    let k = k.to_lowercase();
    ["passw", "pwd", "secret", "token", "apikey", "api_key", "api-key", "api.key", "private", "credential"]
        .iter()
        .any(|s| k.contains(s))
}

pub fn display_value(key: &str, val: &str, mask: bool) -> String {
    if val.starts_with("![") {
        "🔒 encrypted".into()
    } else if mask && is_secret_key(key) && !val.is_empty() {
        "••••••".into()
    } else {
        val.to_string()
    }
}

/// Expand `${…}` in `raw` once per env file of `repo` (non-default files; defaults act as fallback).
/// Unresolved placeholders are left in place.
pub fn resolve(idx: &Index, repo: &str, raw: &str, ph: &Regex) -> Vec<(String, String)> {
    let Some(rp) = idx.iter().find(|r| r.repo == repo) else {
        return vec![(String::new(), raw.to_string())];
    };
    if !raw.contains("${") || rp.files.is_empty() {
        return vec![(String::new(), raw.to_string())];
    }
    let defaults: Vec<&PropFile> = rp.files.iter().filter(|f| f.is_default).collect();
    let envs: Vec<&PropFile> = rp.files.iter().filter(|f| !f.is_default).collect();
    let targets = if envs.is_empty() { defaults.clone() } else { envs };
    targets
        .iter()
        .map(|f| {
            let mut text = raw.to_string();
            for _ in 0..4 {
                let next = ph
                    .replace_all(&text, |c: &regex::Captures| {
                        let k = c[1].trim().trim_start_matches("secure::");
                        f.props
                            .get(k)
                            .or_else(|| defaults.iter().find_map(|d| d.props.get(k)))
                            .cloned()
                            .unwrap_or_else(|| c[0].to_string())
                    })
                    .into_owned();
                if next == text {
                    break;
                }
                text = next;
            }
            (f.env.clone(), text)
        })
        .collect()
}

fn group_join(pairs: Vec<(String, String)>) -> String {
    let mut order: Vec<String> = vec![];
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (env, d) in pairs {
        if !map.contains_key(&d) {
            order.push(d.clone());
        }
        map.entry(d).or_default().push(env);
    }
    order
        .iter()
        .map(|d| {
            let envs: Vec<&str> = map[d].iter().map(|s| s.as_str()).filter(|s| !s.is_empty()).collect();
            if envs.is_empty() {
                d.clone()
            } else {
                format!("{}: {}", envs.join(", "), d)
            }
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn fmt_resolved(res: &[(String, String)], key: &str, mask: bool) -> String {
    let pairs = res
        .iter()
        .map(|(e, t)| {
            let d = if t.contains("${") {
                "⚠ undefined".to_string()
            } else {
                display_value(key, t, mask)
            };
            (e.clone(), d)
        })
        .collect();
    group_join(pairs)
}

// ───────────────────────────── cron / frequency analysis ─────────────────────────────

fn trim_num(x: f64) -> String {
    if (x - x.round()).abs() < 0.05 {
        format!("{:.0}", x)
    } else {
        format!("{:.1}", x)
    }
}

fn rate(runs: f64) -> String {
    if runs >= 1.0 {
        format!("{}/day", trim_num(runs))
    } else if runs * 7.0 >= 1.0 {
        format!("{}/week", trim_num(runs * 7.0))
    } else {
        format!("{}/month", trim_num(runs * 30.4))
    }
}

fn count(f: &str, lo: u32, hi: u32) -> Option<u32> {
    if f == "*" || f == "?" {
        return Some(hi - lo + 1);
    }
    let mut total = 0u32;
    for tok in f.split(',') {
        let (base, step) = match tok.split_once('/') {
            Some((b, s)) => (b, Some(s.parse::<u32>().ok()?)),
            None => (tok, None),
        };
        let (a, b) = if base == "*" || base == "?" {
            (lo, hi)
        } else if let Some((a, b)) = base.split_once('-') {
            (a.parse().ok()?, b.parse().ok()?)
        } else if let Ok(n) = base.parse::<u32>() {
            if step.is_some() {
                (n, hi)
            } else {
                (n, n)
            }
        } else {
            total += 1; // L, W, # …
            continue;
        };
        if b < a {
            return None;
        }
        total += (b - a) / step.unwrap_or(1).max(1) + 1;
    }
    Some(total.min(hi - lo + 1))
}

/// Quartz/Unix cron → (description, runs per day)
pub fn cron_info(expr: &str) -> Option<(String, f64)> {
    let mut f: Vec<String> = expr.split_whitespace().map(|s| s.to_uppercase()).collect();
    if f.len() == 5 {
        f.insert(0, "0".into());
    }
    if f.len() < 6 || f.len() > 7 {
        return None;
    }
    for (i, n) in ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"]
        .iter()
        .enumerate()
    {
        f[4] = f[4].replace(n, &(i + 1).to_string());
    }
    for (i, n) in ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"].iter().enumerate() {
        f[5] = f[5].replace(n, &(i + 1).to_string());
    }
    let (sec, min, hour) = (count(&f[0], 0, 59)?, count(&f[1], 0, 59)?, count(&f[2], 0, 23)?);
    let wild = |s: &str| s == "*" || s == "?";
    let mut day = 1.0f64;
    if !wild(&f[3]) {
        day *= count(&f[3], 1, 31)? as f64 / 30.4;
    }
    if !wild(&f[4]) {
        day *= count(&f[4], 1, 12)? as f64 / 12.0;
    }
    if !wild(&f[5]) {
        day *= count(&f[5], 1, 7)? as f64 / 7.0;
    }
    let runs = (sec * min * hour) as f64 * day.min(1.0);
    let daily = wild(&f[3]) && wild(&f[4]) && wild(&f[5]);
    let num = |s: &str| s.parse::<u32>().ok();
    let desc = if daily && sec == 1 && min == 1 && hour == 1 {
        match (num(&f[2]), num(&f[1])) {
            (Some(h), Some(m)) => format!("daily at {h:02}:{m:02}"),
            _ => format!("~{}", rate(runs)),
        }
    } else if daily && sec == 1 && hour == 24 && min > 1 && min < 60 {
        format!("every {} min (~{})", 60 / min, rate(runs))
    } else if daily && sec == 1 && hour == 24 && min == 1 {
        format!("hourly at :{:02} (~{})", num(&f[1]).unwrap_or(0), rate(runs))
    } else {
        format!("~{}", rate(runs))
    };
    Some((desc, runs))
}

fn freq_info(t: &str, unit: &str) -> Option<(String, f64)> {
    let n: f64 = t.trim().parse().ok()?;
    if n <= 0.0 {
        return None;
    }
    let ms = match unit.to_uppercase().as_str() {
        "NANOSECONDS" => 1e-6,
        "MICROSECONDS" => 1e-3,
        "SECONDS" => 1000.0,
        "MINUTES" => 60_000.0,
        "HOURS" => 3_600_000.0,
        "DAYS" => 86_400_000.0,
        _ => 1.0,
    };
    let interval = n * ms;
    let runs = 86_400_000.0 / interval;
    let human = if interval >= 3_600_000.0 {
        format!("{} h", trim_num(interval / 3_600_000.0))
    } else if interval >= 60_000.0 {
        format!("{} min", trim_num(interval / 60_000.0))
    } else if interval >= 1000.0 {
        format!("{} s", trim_num(interval / 1000.0))
    } else {
        format!("{} ms", trim_num(interval))
    };
    Some((format!("every {human} (~{})", rate(runs)), runs))
}

// ───────────────────────────── per-hit processing ─────────────────────────────

#[derive(Default)]
pub struct Stats {
    pub sched_cron: usize,
    pub sched_ff: usize,
    pub sched_cfg: usize,
    pub literal_runs: f64,
    pub env_runs: BTreeMap<String, f64>,
    pub unknown: usize,
}

pub fn summary_lines(ins: &Insight, s: &Stats) -> Vec<String> {
    let mut v = vec![];
    if ins.special == Special::Scheduler {
        v.push(format!(
            "Schedulers in flows: {} ({} cron, {} fixed-frequency) · cron-like keys in config files: {}",
            s.sched_cron + s.sched_ff,
            s.sched_cron,
            s.sched_ff,
            s.sched_cfg
        ));
        if !s.env_runs.is_empty() {
            let parts: Vec<String> = s
                .env_runs
                .iter()
                .map(|(e, r)| format!("{e}: {:.0}", r + s.literal_runs))
                .collect();
            v.push(format!("Estimated flow runs/day: {}", parts.join(" · ")));
        } else if s.literal_runs > 0.0 {
            v.push(format!("Estimated flow runs/day: {:.0}", s.literal_runs));
        }
        if s.unknown > 0 {
            v.push(format!(
                "{} scheduler(s) could not be estimated (custom expression or undefined property)",
                s.unknown
            ));
        }
    }
    v
}

fn mask_text(re: &Regex, text: &str) -> (String, Vec<(usize, usize)>) {
    let mut out = String::new();
    let mut ranges = vec![];
    let mut last = 0usize;
    for c in re.captures_iter(text) {
        let (g1, g2) = (c.get(1).unwrap(), c.get(2).unwrap());
        out.push_str(&text[last..g1.start()]);
        let s = out.len();
        out.push_str(g1.as_str());
        ranges.push((s, out.len()));
        out.push_str("••••••");
        last = g2.end();
    }
    out.push_str(&text[last..]);
    (out, ranges)
}

/// Turn a raw ripgrep hit into zero or more enriched hits for the given insight.
pub fn process(
    ins: &Insight,
    c: &Compiled,
    mut hit: Hit,
    cache: &mut FileCache,
    idx: &Index,
    mask: bool,
    st: &mut Stats,
) -> Vec<Hit> {
    if let Some(s) = &c.skip {
        if s.is_match(&hit.text) {
            return vec![];
        }
    }
    let is_xml = hit.path.to_ascii_lowercase().ends_with(".xml");
    let ctx = if is_xml {
        cache.element_text(&hit.path, hit.line).unwrap_or_else(|| hit.text.clone())
    } else {
        hit.text.clone()
    };
    let val = first_cap(&c.extract, &ctx);
    let info = c.info.as_ref().and_then(|r| first_cap(std::slice::from_ref(r), &ctx));

    match ins.special {
        Special::None => {
            hit.value = val.unwrap_or_default();
            hit.info = info.unwrap_or_default();
            vec![hit]
        }
        Special::Secrets => {
            hit.value = val.unwrap_or_default();
            hit.info = "plain text".into();
            if mask {
                let (t, r) = mask_text(&c.mask, &hit.text);
                if !r.is_empty() {
                    hit.text = t;
                    hit.ranges = r;
                }
            }
            vec![hit]
        }
        Special::Scheduler => {
            let Some(raw) = val else { return vec![hit] };
            hit.value = raw.clone();
            if is_xml {
                let ff = ctx.contains("fixed-frequency");
                let unit = c
                    .unit
                    .captures(&ctx)
                    .map(|m| m[1].to_string())
                    .unwrap_or_else(|| "MILLISECONDS".into());
                let res = resolve(idx, &hit.repo, &raw, &c.ph);
                let mut pairs = vec![];
                let mut any_unknown = false;
                for (env, t) in res {
                    let calc = if ff { freq_info(&t, &unit) } else { cron_info(&t) };
                    match calc {
                        Some((d, runs)) => {
                            if env.is_empty() {
                                st.literal_runs += runs;
                            } else {
                                *st.env_runs.entry(env.clone()).or_default() += runs;
                            }
                            pairs.push((env, d));
                        }
                        None => {
                            any_unknown = true;
                            let d = if t.contains("${") { "⚠ undefined".to_string() } else { format!("? {t}") };
                            pairs.push((env, d));
                        }
                    }
                }
                if any_unknown {
                    st.unknown += 1;
                }
                if ff {
                    st.sched_ff += 1;
                } else {
                    st.sched_cron += 1;
                }
                hit.info = group_join(pairs);
            } else {
                st.sched_cfg += 1;
                hit.info = cron_info(&raw).map(|x| x.0).unwrap_or_default();
            }
            vec![hit]
        }
        Special::Placeholders | Special::UndefinedPlaceholders => {
            let mut out = vec![];
            let mut seen = HashSet::new();
            for m in c.ph.captures_iter(&hit.text) {
                let key = m[1].trim().to_string();
                if !seen.insert(key.clone()) {
                    continue;
                }
                let k = key.trim_start_matches("secure::").to_string();
                let runtime = k.starts_with("mule.") || k == "env";
                let res = resolve(idx, &hit.repo, &format!("${{{k}}}"), &c.ph);
                let unresolved = res.iter().any(|(_, t)| t.contains("${"));
                let only_undef = ins.special == Special::UndefinedPlaceholders;
                if only_undef && (!unresolved || runtime) {
                    continue;
                }
                let g = m.get(0).unwrap();
                let mut h = hit.clone();
                h.value = key;
                h.ranges = vec![(g.start(), g.end())];
                h.info = if runtime {
                    "(runtime property)".into()
                } else if only_undef {
                    let missing: Vec<&str> = res
                        .iter()
                        .filter(|(_, t)| t.contains("${"))
                        .map(|(e, _)| e.as_str())
                        .filter(|e| !e.is_empty())
                        .collect();
                    if missing.is_empty() {
                        "⚠ not found in any config file of this repo".into()
                    } else {
                        format!("⚠ missing in: {}", missing.join(", "))
                    }
                } else {
                    fmt_resolved(&res, &k, mask)
                };
                out.push(h);
            }
            out
        }
    }
}
