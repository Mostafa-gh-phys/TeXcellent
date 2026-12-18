use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectFilePayload {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub language: String,
    #[serde(default, rename = "binaryBase64")]
    pub binary_base64: Option<String>,
    #[serde(default, rename = "mimeType")]
    pub mime_type: Option<String>,
    #[serde(default, rename = "updatedAt")]
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TexBinaryInfo {
    pub path: String,
    pub version: String,
    pub distribution: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedTexInstallation {
    #[serde(rename = "hasNative")]
    pub has_native: bool,
    #[serde(rename = "detectedDistribution")]
    pub detected_distribution: Option<String>,
    #[serde(rename = "detectedFamily")]
    pub detected_family: Option<String>,
    #[serde(rename = "detectedBinDir")]
    pub detected_bin_dir: Option<String>,
    #[serde(rename = "versionBanner")]
    pub version_banner: Option<String>,
    pub binaries: HashMap<String, Option<TexBinaryInfo>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompileLogEntry {
    pub level: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct CompilerOptions {
    pub interaction_mode: String,
    pub compile_passes: String,
    pub bibliography_tool: String,
    pub output_format: String,
    pub file_line_error: bool,
    pub halt_on_error: bool,
    pub shell_escape: bool,
    pub synctex: bool,
    pub extra_args: String,
}

const KNOWN_TEX_BINS: &[&str] = &[
    "xelatex",
    "pdflatex",
    "lualatex",
    "latex",
    "latexmk",
    "bibtex",
    "biber",
    "kpsewhich",
    "dvipdfmx",
];

pub fn sanitize_relative_tex_path_clean(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    let parts: Vec<&str> = normalized
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .collect();
    if parts.is_empty() {
        "main.tex".to_string()
    } else {
        parts.join("/")
    }
}

pub fn safe_basename(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    normalized
        .rsplit('/')
        .find(|s| !s.is_empty() && *s != "." && *s != "..")
        .unwrap_or("main.tex")
        .to_string()
}

pub fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{:02X}", byte)),
        }
    }
    out
}

pub fn strip_latex_comments(source: &str) -> String {
    source
        .lines()
        .map(|line| {
            let bytes = line.as_bytes();
            for i in 0..bytes.len() {
                if bytes[i] == b'%' && (i == 0 || bytes[i - 1] != b'\\') {
                    return &line[..i];
                }
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn infer_preferred_compiler_mode(source: &str, current_mode: &str) -> String {
    let stripped = strip_latex_comments(source);
    let xe_re = Regex::new(r"(?i)\\usepackage(?:\[[^\]]*\])?\{[^}]*\bxepersian\b[^}]*\}").ok();
    if xe_re.as_ref().map_or(false, |r| r.is_match(&stripped)) {
        return "xelatex".to_string();
    }
    if current_mode == "pdflatex" || current_mode == "latex" {
        let fs_re =
            Regex::new(r"(?i)\\usepackage(?:\[[^\]]*\])?\{[^}]*\b(?:fontspec|polyglossia)\b[^}]*\}")
                .ok();
        if fs_re.as_ref().map_or(false, |r| r.is_match(&stripped)) {
            return "xelatex".to_string();
        }
    }
    current_mode.to_string()
}

pub fn infer_project_compiler_mode(files: &[ProjectFilePayload], current_mode: &str) -> String {
    if current_mode == "latexmk" {
        return "latexmk".to_string();
    }
    let ext_re = Regex::new(r"(?i)\.(?:tex|sty|cls|ltx|def|cfg)$").ok();
    let combined = files
        .iter()
        .filter(|f| ext_re.as_ref().map_or(false, |r| r.is_match(&f.name)))
        .map(|f| strip_latex_comments(&f.content))
        .collect::<Vec<_>>()
        .join("\n");
    infer_preferred_compiler_mode(&combined, current_mode)
}

pub fn parse_extra_cli_args(raw: &str) -> Vec<String> {
    let re = Regex::new(r"^-[a-zA-Z0-9][a-zA-Z0-9=_-]*$").unwrap();
    raw.split_whitespace()
        .filter(|t| re.is_match(t))
        .map(ToString::to_string)
        .collect()
}

pub fn build_compiler_cli_args(
    mode: &str,
    main_file_name: &str,
    opts: &CompilerOptions,
    source_hint: &str,
) -> Vec<String> {
    let safe_main = sanitize_relative_tex_path_clean(main_file_name);
    let extra_flags = parse_extra_cli_args(&opts.extra_args);
    let mut args = Vec::new();

    if mode == "latexmk" {
        let stripped = strip_latex_comments(source_hint);
        let has_engine_flag = extra_flags.iter().any(|f| {
            matches!(
                f.as_str(),
                "-pdf" | "-xelatex" | "-lualatex" | "-dvi" | "-ps" | "-pdflatex"
            )
        });
        if !has_engine_flag {
            let xe_re =
                Regex::new(r"(?i)\\usepackage(?:\[[^\]]*\])?\{[^}]*\b(?:xepersian|fontspec|polyglossia)\b[^}]*\}")
                    .unwrap();
            let lua_re =
                Regex::new(r"(?i)\\usepackage(?:\[[^\]]*\])?\{[^}]*\b(?:luacode|luatexja)\b[^}]*\}")
                    .unwrap();
            if xe_re.is_match(&stripped) {
                args.push("-xelatex".to_string());
            } else if lua_re.is_match(&stripped) {
                args.push("-lualatex".to_string());
            } else {
                args.push("-pdf".to_string());
            }
        }
        args.push(format!("-interaction={}", opts.interaction_mode));
        if opts.file_line_error {
            args.push("-file-line-error".to_string());
        }
        if opts.halt_on_error {
            args.push("-halt-on-error".to_string());
        }
        if opts.synctex {
            args.push("-synctex=1".to_string());
        }
        if opts.shell_escape {
            args.push("-shell-escape".to_string());
        }
        args.extend(extra_flags);
        args.push(safe_main);
        return args;
    }

    args.push(format!("-interaction={}", opts.interaction_mode));
    if opts.file_line_error {
        args.push("-file-line-error".to_string());
    }
    if opts.halt_on_error {
        args.push("-halt-on-error".to_string());
    }
    if opts.synctex {
        args.push("-synctex=1".to_string());
    }
    if opts.shell_escape {
        args.push("-shell-escape".to_string());
    }

    if opts.output_format == "dvi" {
        if mode == "pdflatex" || mode == "lualatex" {
            args.push("-output-format=dvi".to_string());
        } else if mode == "xelatex" {
            args.push("-no-pdf".to_string());
        }
    } else if opts.output_format == "draft" {
        if mode == "pdflatex" || mode == "lualatex" {
            args.push("-draftmode".to_string());
        } else if mode == "xelatex" {
            args.push("-no-pdf".to_string());
        }
    }

    args.extend(extra_flags);
    args.push(safe_main);
    args
}

pub fn resolve_bibliography_tool(
    source: &str,
    files: &[ProjectFilePayload],
    preferred: &str,
) -> String {
    if matches!(preferred, "none" | "bibtex" | "biber") {
        return preferred.to_string();
    }
    let has_bib_file = files
        .iter()
        .any(|f| f.name.to_ascii_lowercase().ends_with(".bib"));
    let has_biblatex =
        Regex::new(r"(?i)\\usepackage(?:\[[^\]]*\])?\{[^}]*biblatex[^}]*\}")
            .unwrap()
            .is_match(source);
    let has_bib_cmd = Regex::new(r"(?i)\\bibliography\{|\\addbibresource\{|\\cite\{")
        .unwrap()
        .is_match(source);

    if !has_bib_file && !has_bib_cmd && !has_biblatex {
        return "none".to_string();
    }
    if has_biblatex || source.contains("\\addbibresource{") {
        return "biber".to_string();
    }
    if source.contains("\\bibliography{") && has_bib_file {
        return "bibtex".to_string();
    }
    "none".to_string()
}

pub fn resolve_pass_count(mode: &str, compile_passes: &str, source: &str, bib_tool: &str) -> usize {
    if mode == "latexmk" || compile_passes == "1" {
        return 1;
    }
    if compile_passes == "2" {
        return 2;
    }
    if compile_passes == "3" {
        return 3;
    }
    if bib_tool != "none" {
        return 3;
    }
    let xref_re = Regex::new(
        r"(?i)\\tableofcontents\b|\\listoffigures\b|\\listoftables\b|\\ref\{|\\pageref\{|\\eqref\{|\\label\{",
    )
    .unwrap();
    if xref_re.is_match(source) {
        2
    } else {
        1
    }
}

pub fn normalize_custom_tex_path_entries(raw: Option<&str>) -> Vec<String> {
    let trimmed = match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => t,
        None => return Vec::new(),
    };
    let mut entries = Vec::new();
    let path = Path::new(trimmed);
    let base_lower = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let stem = base_lower.strip_suffix(".exe").unwrap_or(&base_lower);
    if base_lower.ends_with(".exe") || KNOWN_TEX_BINS.contains(&stem) {
        if let Some(parent) = path.parent() {
            let p_str = parent.to_string_lossy().to_string();
            if !p_str.is_empty() && p_str != "." && p_str != trimmed {
                entries.push(p_str);
            }
        }
    }
    if !entries.contains(&trimmed.to_string()) {
        entries.push(trimmed.to_string());
    }
    entries
}

pub fn collect_standard_tex_search_dirs(custom_dir: Option<&str>) -> Vec<String> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    let mut push_unique = |s: String| {
        if !s.is_empty() && seen.insert(s.clone()) {
            dirs.push(s);
        }
    };

    for entry in normalize_custom_tex_path_entries(custom_dir) {
        push_unique(entry);
    }
    if let Ok(env_dir) = env::var("TEX_BIN_DIR") {
        for entry in normalize_custom_tex_path_entries(Some(&env_dir)) {
            push_unique(entry);
        }
    }

    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));

    #[cfg(target_os = "windows")]
    {
        let local_app_data =
            env::var("LOCALAPPDATA").unwrap_or_else(|_| home.join("AppData").join("Local").to_string_lossy().to_string());
        let app_data =
            env::var("APPDATA").unwrap_or_else(|_| home.join("AppData").join("Roaming").to_string_lossy().to_string());
        let program_files = env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".to_string());
        for yr in ["2026", "2025", "2024", "2023", "2022", "2021", "2020"] {
            push_unique(format!("C:\\texlive\\{yr}\\bin\\windows"));
            push_unique(format!("C:\\texlive\\{yr}\\bin\\win32"));
        }
        push_unique(Path::new(&app_data).join("TinyTeX").join("bin").join("windows").to_string_lossy().to_string());
        push_unique(Path::new(&program_files).join("MiKTeX").join("miktex").join("bin").join("x64").to_string_lossy().to_string());
        push_unique(Path::new(&local_app_data).join("Programs").join("MiKTeX").join("miktex").join("bin").join("x64").to_string_lossy().to_string());
        push_unique("C:\\miktex-portable\\texmfs\\install\\miktex\\bin\\x64".to_string());
    }

    #[cfg(not(target_os = "windows"))]
    {
        #[cfg(target_os = "macos")]
        {
            push_unique("/Library/TeX/texbin".to_string());
            push_unique(home.join("Library/TinyTeX/bin/universal-darwin").to_string_lossy().to_string());
            push_unique("/opt/homebrew/bin".to_string());
            push_unique("/usr/local/bin".to_string());
        }
        #[cfg(not(target_os = "macos"))]
        {
            push_unique("/usr/bin".to_string());
            push_unique("/usr/local/bin".to_string());
            push_unique(home.join(".TinyTeX/bin/x86_64-linux").to_string_lossy().to_string());
            push_unique(home.join(".TinyTeX/bin/aarch64-linux").to_string_lossy().to_string());
        }
        push_unique(home.join("bin").to_string_lossy().to_string());
        push_unique(home.join(".miktex/texmfs/install/miktex/bin/x64").to_string_lossy().to_string());
        push_unique(home.join("miktex-portable/texmfs/install/miktex/bin/x64").to_string_lossy().to_string());

        for yr in ["2026", "2025", "2024", "2023", "2022", "2021", "2020"] {
            let base = format!("/usr/local/texlive/{yr}/bin");
            if let Ok(read_dir) = std::fs::read_dir(&base) {
                for entry in read_dir.flatten() {
                    push_unique(entry.path().to_string_lossy().to_string());
                }
            }
        }
    }

    dirs
}

fn is_appimage_mount_value(value: &str, app_dir: &str) -> bool {
    value.contains("/tmp/.mount_")
        || value.contains("/.mount_")
        || (!app_dir.is_empty() && value.contains(app_dir))
}

pub fn apply_sanitized_tex_env(
    cmd: &mut Command,
    extra_dirs: &[String],
    tex_root_dir: Option<&Path>,
) {
    let app_dir = env::var("APPDIR").unwrap_or_default();
    let sep = if cfg!(windows) { ";" } else { ":" };

    if let Ok(orig) = env::var("APPIMAGE_ORIGINAL_LD_LIBRARY_PATH")
        .or_else(|_| env::var("ORIG_LD_LIBRARY_PATH"))
    {
        if orig.trim().is_empty() {
            cmd.env_remove("LD_LIBRARY_PATH");
        } else {
            cmd.env("LD_LIBRARY_PATH", orig);
        }
    } else if let Ok(ld) = env::var("LD_LIBRARY_PATH") {
        let cleaned: Vec<&str> = ld
            .split(sep)
            .filter(|e| !e.is_empty() && !is_appimage_mount_value(e, &app_dir))
            .collect();
        if cleaned.is_empty() {
            cmd.env_remove("LD_LIBRARY_PATH");
        } else {
            cmd.env("LD_LIBRARY_PATH", cleaned.join(sep));
        }
    }

    for key in ["XDG_DATA_DIRS", "XDG_CONFIG_DIRS", "PERL5LIB", "PERLLIB", "PYTHONPATH"] {
        if let Ok(val) = env::var(key) {
            let cleaned: Vec<&str> = val
                .split(sep)
                .filter(|e| !e.is_empty() && !is_appimage_mount_value(e, &app_dir))
                .collect();
            if cleaned.is_empty() {
                cmd.env_remove(key);
            } else {
                cmd.env(key, cleaned.join(sep));
            }
        }
    }

    for key in [
        "LD_PRELOAD",
        "GSETTINGS_SCHEMA_DIR",
        "GTK_PATH",
        "GDK_PIXBUF_MODULEDIR",
        "QT_PLUGIN_PATH",
        "QT_QPA_PLATFORM_PLUGIN_PATH",
        "FONTCONFIG_PATH",
        "FONTCONFIG_FILE",
        "PYTHONHOME",
    ] {
        if let Ok(val) = env::var(key) {
            if is_appimage_mount_value(&val, &app_dir) {
                cmd.env_remove(key);
            }
        }
    }

    for key in ["APPDIR", "APPIMAGE", "ARGV0", "OWD"] {
        cmd.env_remove(key);
    }

    if !extra_dirs.is_empty() {
        let current_path = env::var("PATH").unwrap_or_default();
        let joined = if current_path.is_empty() {
            extra_dirs.join(sep)
        } else {
            format!("{}{sep}{current_path}", extra_dirs.join(sep))
        };
        cmd.env("PATH", joined);
    }

    if let Some(root) = tex_root_dir {
        let path_sep = std::path::MAIN_SEPARATOR;
        let recursive = format!("{}{path_sep}{path_sep}", root.to_string_lossy());
        for var in ["TEXINPUTS", "BIBINPUTS", "BSTINPUTS"] {
            let existing = env::var(var).unwrap_or_default();
            let val = if existing.trim().is_empty() {
                format!("{recursive}{sep}")
            } else if existing.ends_with(sep) {
                format!("{recursive}{sep}{existing}")
            } else {
                format!("{recursive}{sep}{existing}{sep}")
            };
            cmd.env(var, val);
        }
    }
}

fn classify_distribution(banner: &str, bin_path: &str) -> Option<String> {
    let lower = format!("{banner} {bin_path}").to_ascii_lowercase();
    if lower.contains("miktex") {
        return Some(if lower.contains("portable") {
            "miktex-portable".to_string()
        } else {
            "miktex-24".to_string()
        });
    }
    if lower.contains("2025") || lower.contains("2026") {
        return Some("texlive-2025".to_string());
    }
    if lower.contains("2024") || lower.contains("texlive") {
        return Some("texlive-2024".to_string());
    }
    None
}

fn classify_family(banner: &str, bin_path: &str) -> String {
    let lower = format!("{banner} {bin_path}").to_ascii_lowercase();
    if lower.contains("miktex") {
        "MiKTeX".to_string()
    } else if lower.contains("tinytex") {
        "TinyTeX".to_string()
    } else if lower.contains("texlive") || lower.contains("tex live") {
        "TeX Live".to_string()
    } else {
        "TeX".to_string()
    }
}

fn inspect_tex_binary(bin_path: &Path) -> (String, String) {
    let mut cmd = Command::new(bin_path);
    cmd.arg("--version");
    let parent_dirs = bin_path
        .parent()
        .map(|p| vec![p.to_string_lossy().to_string()])
        .unwrap_or_default();
    apply_sanitized_tex_env(&mut cmd, &parent_dirs, None);

    match cmd.output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let first = stdout
                .lines()
                .find(|l| !l.trim().is_empty())
                .map(|l| l.trim().to_string())
                .unwrap_or_else(|| "Installed".to_string());
            let dist = classify_distribution(&first, &bin_path.to_string_lossy())
                .unwrap_or_else(|| "texlive-2025".to_string());
            (first, dist)
        }
        Err(_) => ("Detected on system".to_string(), "texlive-2025".to_string()),
    }
}

pub fn detect_local_tex_installation(custom_dir: Option<&str>) -> DetectedTexInstallation {
    let engines = ["xelatex", "pdflatex", "lualatex", "latex", "latexmk"];
    let aux = ["bibtex", "biber", "kpsewhich", "dvipdfmx"];
    let search_dirs = collect_standard_tex_search_dirs(custom_dir);
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let lookup_cmd = if cfg!(windows) { "where" } else { "which" };

    let mut binaries: HashMap<String, Option<TexBinaryInfo>> = HashMap::new();
    let mut detected_bin_dir: Option<String> = None;
    let mut detected_distribution: Option<String> = None;
    let mut detected_family: Option<String> = None;
    let mut version_banner: Option<String> = None;

    for cmd_name in engines.iter().chain(aux.iter()) {
        let mut found: Option<PathBuf> = None;
        for dir in &search_dirs {
            let candidate = Path::new(dir).join(format!("{cmd_name}{ext}"));
            if candidate.is_file() {
                found = Some(candidate);
                break;
            }
        }
        if found.is_none() {
            let mut lookup = Command::new(lookup_cmd);
            lookup.arg(cmd_name);
            apply_sanitized_tex_env(&mut lookup, &search_dirs, None);
            if let Ok(out) = lookup.output() {
                if out.status.success() {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    if let Some(first) = stdout.lines().find(|l| !l.trim().is_empty()) {
                        found = Some(PathBuf::from(first.trim()));
                    }
                }
            }
        }

        if let Some(path) = found {
            let (version, dist) = inspect_tex_binary(&path);
            let path_str = path.to_string_lossy().to_string();
            binaries.insert(
                cmd_name.to_string(),
                Some(TexBinaryInfo {
                    path: path_str.clone(),
                    version: version.clone(),
                    distribution: dist,
                }),
            );
            if engines.contains(cmd_name) {
                if detected_bin_dir.is_none() {
                    detected_bin_dir = path.parent().map(|p| p.to_string_lossy().to_string());
                }
                if version_banner.is_none() {
                    version_banner = Some(version.clone());
                }
                if detected_distribution.is_none() {
                    detected_distribution = classify_distribution(&version, &path_str);
                }
                if detected_family.is_none() {
                    detected_family = Some(classify_family(&version, &path_str));
                }
            }
        } else {
            binaries.insert(cmd_name.to_string(), None);
        }
    }

    let has_native = engines
        .iter()
        .any(|e| binaries.get(*e).and_then(|v| v.as_ref()).is_some());

    DetectedTexInstallation {
        has_native,
        detected_distribution,
        detected_family,
        detected_bin_dir,
        version_banner,
        binaries,
    }
}

pub fn extract_primary_tex_error(combined_log: &str, mode: &str, output_format: &str) -> String {
    let lower = combined_log.to_ascii_lowercase();
    if mode != "xelatex"
        && lower.contains("xepersian")
        && (lower.contains("xetex") || lower.contains("xelatex") || lower.contains("fatal"))
    {
        return format!(
            "Package xepersian requires XeLaTeX (current mode: {}). Switch compiler to XeLaTeX.",
            mode.to_ascii_uppercase()
        );
    }
    if (mode == "pdflatex" || mode == "latex")
        && (lower.contains("fontspec") || lower.contains("polyglossia") || lower.contains("bidi"))
        && (lower.contains("xetex") || lower.contains("luatex") || lower.contains("fatal"))
    {
        return format!(
            "Package fontspec/bidi requires XeLaTeX or LuaLaTeX (current mode: {}). Switch compiler to XeLaTeX.",
            mode.to_ascii_uppercase()
        );
    }
    if let Some(cap) = Regex::new(r"(?i)!\s*LaTeX Error:\s*(File `[^']+' not found\.?)")
        .unwrap()
        .captures(combined_log)
    {
        return cap[1].trim().to_string();
    }
    if let Some(cap) = Regex::new(r"(?m)^!\s*(.+)$").unwrap().captures(combined_log) {
        return cap[1].trim().to_string();
    }
    if let Some(cap) = Regex::new(r"(?m)^[^\s:]+\.tex:\d+:\s*(.+)$")
        .unwrap()
        .captures(combined_log)
    {
        return cap[1].trim().to_string();
    }
    if output_format != "pdf" {
        return format!(
            "Compiled in {} mode without PDF output.",
            output_format.to_ascii_uppercase()
        );
    }
    "Native compiler halted before producing a PDF file.".to_string()
}

pub fn parse_native_tex_diagnostics(
    combined_log: &str,
    mode: &str,
    output_format: &str,
    compile_ok: bool,
) -> Vec<CompileLogEntry> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let lines: Vec<&str> = combined_log.lines().collect();

    let fl_re = Regex::new(r"^(?:\./)?([^\s:]+\.(?:tex|sty|cls|ltx)):(\d+):\s*(.+)$").unwrap();
    let l_re = Regex::new(r"^l\.(\d+)\b").unwrap();
    let warn_re = Regex::new(
        r"(?i)^(?:LaTeX|Package\s+[A-Za-z0-9_-]+|Class\s+[A-Za-z0-9_-]+)\s+Warning:\s*(.+)$",
    )
    .unwrap();
    let line_num_re = Regex::new(r"(?i)on input line (\d+)").unwrap();

    let mut push_unique = |entry: CompileLogEntry| {
        let key = format!(
            "{}:{}:{}:{}",
            entry.level,
            entry.file.as_deref().unwrap_or(""),
            entry.line.unwrap_or(0),
            entry.message
        );
        if seen.insert(key) {
            entries.push(entry);
        }
    };

    for i in 0..lines.len() {
        let raw = lines[i].trim();
        if raw.is_empty() {
            continue;
        }
        if let Some(cap) = fl_re.captures(raw) {
            push_unique(CompileLogEntry {
                level: "error".to_string(),
                file: Some(safe_basename(&cap[1])),
                line: cap[2].parse().ok(),
                message: cap[3].trim().to_string(),
            });
            continue;
        }
        if let Some(msg_part) = raw.strip_prefix("! ") {
            let mut msg = msg_part.trim().to_string();
            let mut found_line = None;
            for j in (i + 1)..lines.len().min(i + 6) {
                if let Some(cap) = l_re.captures(lines[j].trim()) {
                    found_line = cap[1].parse().ok();
                    break;
                }
            }
            if msg.to_ascii_lowercase().contains("xepersian") && mode != "xelatex" {
                msg = format!(
                    "Package xepersian requires XeLaTeX (current mode: {}). {msg}",
                    mode.to_ascii_uppercase()
                );
            }
            push_unique(CompileLogEntry {
                level: "error".to_string(),
                file: None,
                line: found_line,
                message: msg,
            });
            continue;
        }
        if warn_re.is_match(raw) {
            let mut full = raw.to_string();
            if i + 1 < lines.len() && lines[i + 1].trim().starts_with('(') {
                let cont = lines[i + 1].trim();
                if let Some(idx) = cont.find(") ") {
                    full.push(' ');
                    full.push_str(cont[idx + 2..].trim());
                }
            }
            let line = line_num_re
                .captures(&full)
                .and_then(|c| c[1].parse::<u32>().ok());
            push_unique(CompileLogEntry {
                level: "warning".to_string(),
                file: None,
                line,
                message: full,
            });
        }
    }

    if !compile_ok && !entries.iter().any(|e| e.level == "error") {
        entries.push(CompileLogEntry {
            level: "error".to_string(),
            file: None,
            line: None,
            message: extract_primary_tex_error(combined_log, mode, output_format),
        });
    }

    entries.truncate(80);
    entries
}

pub fn get_artifact_mime_type(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".gz") {
        "application/gzip"
    } else if lower.ends_with(".xml") {
        "application/xml; charset=utf-8"
    } else {
        "text/plain; charset=utf-8"
    }
}

pub fn is_inspectable_text_artifact(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        ".aux", ".log", ".toc", ".bbl", ".blg", ".out", ".lof", ".lot", ".bcf", ".run.xml", ".fls",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

pub fn generate_synthetic_aux_content(source: &str, page_count: usize) -> String {
    let mut lines = vec!["\\relax ".to_string()];
    let sec_re = Regex::new(r"\\(section|subsection|subsubsection)\*?\{([^}]+)\}").unwrap();
    let label_re = Regex::new(r"\\label\{([^}]+)\}").unwrap();
    let cite_re = Regex::new(r"\\(?:cite|parencite|textcite|citep|citet)(?:\[[^\]]*\])*\{([^}]+)\}").unwrap();

    for cap in sec_re.captures_iter(source) {
        let lvl = &cap[1];
        let title = cap[2].replace(['{', '}'], "");
        lines.push(format!(
            "\\@writefile{{toc}}{{\\contentsline {{{lvl}}}{{{title}}}{{1}}{{}}}}"
        ));
    }
    for cap in label_re.captures_iter(source) {
        let lbl = cap[1].trim();
        lines.push(format!("\\newlabel{{{lbl}}}{{{{1}}{{1}}{{}}{{}}{{}}}}"));
    }
    let mut seen_cites = HashSet::new();
    let mut idx = 1usize;
    for cap in cite_re.captures_iter(source) {
        for key in cap[1].split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if seen_cites.insert(key.to_string()) {
                lines.push(format!("\\bibcite{{{key}}}{{{idx}}}"));
                idx += 1;
            }
        }
    }
    lines.push(format!("\\gdef\\@abspage@last{{{}}}", page_count.max(1)));
    format!("{}\n", lines.join("\n"))
}

fn pdf_escape_ascii(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            ' '..='~' => out.push(ch),
            _ => out.push(' '),
        }
    }
    out
}

fn strip_basic_latex_inline(input: &str) -> String {
    let comment_re = Regex::new(r"(^|[^\\])%.*$").unwrap();
    let drop_cmd_re = Regex::new(
        r"\\(?:label|ref|eqref|cite|parencite|textcite|citep|citet)\b(?:\[[^\]]*\])*\{[^}]*\}",
    )
    .unwrap();
    let inline_cmd_re = Regex::new(
        r"\\(?:textbf|textit|emph|texttt|textrm|underline|lr|rl|text)\*?\{([^{}]*)\}",
    )
    .unwrap();
    let generic_cmd_re = Regex::new(r"\\[a-zA-Z@]+\*?").unwrap();
    let space_re = Regex::new(r"\s+").unwrap();

    let mut cleaned = comment_re.replace_all(input, "$1").to_string();
    cleaned = drop_cmd_re.replace_all(&cleaned, "").to_string();
    for _ in 0..3 {
        let next = inline_cmd_re.replace_all(&cleaned, "$1").to_string();
        if next == cleaned {
            break;
        }
        cleaned = next;
    }
    cleaned = generic_cmd_re.replace_all(&cleaned, " ").to_string();
    cleaned = cleaned.replace(['{', '}', '$'], "");
    cleaned = cleaned.replace('~', " ");
    space_re.replace_all(&cleaned, " ").trim().to_string()
}

fn wrap_pdf_lines(text: &str, max_chars: usize) -> Vec<String> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let limit = max_chars.max(20);
    let mut lines = Vec::new();
    let mut current = String::new();

    for word in text.split_whitespace() {
        let word_len = word.chars().count();
        if current.is_empty() {
            if word_len > limit {
                let chars: Vec<char> = word.chars().collect();
                for chunk in chars.chunks(limit) {
                    lines.push(chunk.iter().collect::<String>());
                }
            } else {
                current.push_str(word);
            }
        } else if current.chars().count() + 1 + word_len <= limit {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(current);
            current = String::new();
            if word_len > limit {
                let chars: Vec<char> = word.chars().collect();
                for chunk in chars.chunks(limit) {
                    lines.push(chunk.iter().collect::<String>());
                }
            } else {
                current.push_str(word);
            }
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

struct PdfTextBlock {
    font: &'static str,
    size: f32,
    leading: f32,
    gap_before: f32,
    gap_after: f32,
    is_muted: bool,
    rule_after: bool,
    text: String,
    max_chars: usize,
}

/// Pure-Rust valid PDF 1.4 vector generator used only when no local TeX Live / MiKTeX
/// installation is detected on the host machine.
pub fn build_minimal_pdf_from_latex(title: &str, source: &str) -> (Vec<u8>, usize) {
    let title_re = Regex::new(r"\\title\*?\{([^}]+)\}").unwrap();
    let author_re = Regex::new(r"\\author\*?\{([^}]+)\}").unwrap();
    let section_re = Regex::new(r"^\\(section|subsection|subsubsection)\*?\{([^}]+)\}").unwrap();
    let skip_re = Regex::new(
        r"^\\(?:documentclass|usepackage|geometry|hypersetup|settextfont|setlatintextfont|defpersianfont|pagestyle|thispagestyle|maketitle|tableofcontents|bibliography|bibliographystyle|addbibresource|begin|end|setlength|newcommand|renewcommand|definecolor|lstset|input|include)\b",
    )
    .unwrap();

    let doc_title = title_re
        .captures(source)
        .map(|c| strip_basic_latex_inline(&c[1]))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if title.trim().is_empty() {
                "TeXcellent Document".to_string()
            } else {
                title.trim().to_string()
            }
        });
    let doc_author = author_re
        .captures(source)
        .map(|c| strip_basic_latex_inline(&c[1]))
        .filter(|s| !s.is_empty());

    let body = if let Some((_, after_begin)) = source.split_once("\\begin{document}") {
        after_begin
            .split_once("\\end{document}")
            .map(|(inside, _)| inside)
            .unwrap_or(after_begin)
    } else {
        source
    };

    let mut blocks: Vec<PdfTextBlock> = Vec::new();
    blocks.push(PdfTextBlock {
        font: "/F2",
        size: 18.0,
        leading: 23.0,
        gap_before: 0.0,
        gap_after: 4.0,
        is_muted: false,
        rule_after: false,
        text: doc_title,
        max_chars: 52,
    });
    if let Some(author) = doc_author {
        blocks.push(PdfTextBlock {
            font: "/F1",
            size: 10.5,
            leading: 14.5,
            gap_before: 0.0,
            gap_after: 4.0,
            is_muted: true,
            rule_after: false,
            text: author,
            max_chars: 82,
        });
    }
    blocks.push(PdfTextBlock {
        font: "/F3",
        size: 8.5,
        leading: 12.0,
        gap_before: 0.0,
        gap_after: 12.0,
        is_muted: true,
        rule_after: true,
        text: "Built-in fallback preview - install TeX Live or MiKTeX for full LaTeX & XePersian typesetting."
            .to_string(),
        max_chars: 96,
    });

    let mut paragraph_buf = String::new();
    let flush_para = |buf: &mut String, out: &mut Vec<PdfTextBlock>| {
        let cleaned = strip_basic_latex_inline(buf);
        buf.clear();
        if !cleaned.is_empty() {
            out.push(PdfTextBlock {
                font: "/F1",
                size: 10.5,
                leading: 15.0,
                gap_before: 0.0,
                gap_after: 7.0,
                is_muted: false,
                rule_after: false,
                text: cleaned,
                max_chars: 84,
            });
        }
    };

    for raw in body.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            flush_para(&mut paragraph_buf, &mut blocks);
            continue;
        }
        if trimmed.starts_with('%') {
            continue;
        }
        if let Some(cap) = section_re.captures(trimmed) {
            flush_para(&mut paragraph_buf, &mut blocks);
            let level = &cap[1];
            let heading = strip_basic_latex_inline(&cap[2]);
            if !heading.is_empty() {
                let (size, leading, gap_before, max_chars) = match level {
                    "section" => (13.5, 18.0, 10.0, 62),
                    "subsection" => (11.5, 16.0, 8.0, 72),
                    _ => (10.5, 14.5, 6.0, 80),
                };
                blocks.push(PdfTextBlock {
                    font: "/F2",
                    size,
                    leading,
                    gap_before,
                    gap_after: 4.0,
                    is_muted: false,
                    rule_after: false,
                    text: heading,
                    max_chars,
                });
            }
            continue;
        }
        if let Some(item_rest) = trimmed.strip_prefix("\\item") {
            flush_para(&mut paragraph_buf, &mut blocks);
            let cleaned = strip_basic_latex_inline(item_rest);
            if !cleaned.is_empty() {
                blocks.push(PdfTextBlock {
                    font: "/F1",
                    size: 10.5,
                    leading: 14.5,
                    gap_before: 0.0,
                    gap_after: 3.0,
                    is_muted: false,
                    rule_after: false,
                    text: format!("- {cleaned}"),
                    max_chars: 80,
                });
            }
            continue;
        }
        if skip_re.is_match(trimmed) {
            flush_para(&mut paragraph_buf, &mut blocks);
            continue;
        }
        if !paragraph_buf.is_empty() {
            paragraph_buf.push(' ');
        }
        paragraph_buf.push_str(trimmed);
    }
    flush_para(&mut paragraph_buf, &mut blocks);

    let margin_x = 56.0_f32;
    let page_top_y = 782.0_f32;
    let page_bottom_y = 58.0_f32;

    let mut pages_streams: Vec<String> = Vec::new();
    let mut current_stream = String::new();
    let mut cursor_y = page_top_y;

    for block in &blocks {
        let wrapped = wrap_pdf_lines(&block.text, block.max_chars);
        if wrapped.is_empty() {
            continue;
        }
        if cursor_y - block.gap_before - block.leading < page_bottom_y && !current_stream.is_empty() {
            pages_streams.push(current_stream);
            current_stream = String::new();
            cursor_y = page_top_y;
        }
        cursor_y -= block.gap_before;
        if block.is_muted {
            current_stream.push_str("0.38 0.40 0.44 rg\n");
        } else {
            current_stream.push_str("0.08 0.08 0.10 rg\n");
        }

        for line in wrapped {
            if cursor_y - block.leading < page_bottom_y && !current_stream.is_empty() {
                pages_streams.push(current_stream);
                current_stream = String::new();
                cursor_y = page_top_y;
                if block.is_muted {
                    current_stream.push_str("0.38 0.40 0.44 rg\n");
                } else {
                    current_stream.push_str("0.08 0.08 0.10 rg\n");
                }
            }
            let escaped = pdf_escape_ascii(&line);
            current_stream.push_str(&format!(
                "BT\n{} {:.1} Tf\n{:.1} {:.1} Td\n({escaped}) Tj\nET\n",
                block.font, block.size, margin_x, cursor_y
            ));
            cursor_y -= block.leading;
        }

        if block.rule_after {
            let rule_y = cursor_y + 4.0;
            current_stream.push_str(&format!(
                "0.82 0.84 0.87 RG\n0.6 w\n{:.1} {:.1} m\n{:.1} {:.1} l\nS\n",
                margin_x,
                rule_y,
                595.0 - margin_x,
                rule_y
            ));
        }
        cursor_y -= block.gap_after;
    }

    if !current_stream.is_empty() || pages_streams.is_empty() {
        pages_streams.push(current_stream);
    }

    let page_count = pages_streams.len().max(1);
    let mut objects: Vec<String> = Vec::new();
    let mut kids_refs = Vec::with_capacity(page_count);
    for i in 0..page_count {
        kids_refs.push(format!("{} 0 R", 6 + i * 2));
    }

    objects.push("1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_string());
    objects.push(format!(
        "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
        kids_refs.join(" "),
        page_count
    ));
    objects.push("3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_string());
    objects.push("4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>\nendobj\n".to_string());
    objects.push("5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Oblique >>\nendobj\n".to_string());

    for (i, mut content) in pages_streams.into_iter().enumerate() {
        let footer = format!(
            "0.45 0.47 0.50 rg\nBT\n/F1 8.5 Tf\n278.0 30.0 Td\n({} / {}) Tj\nET\n",
            i + 1,
            page_count
        );
        content.push_str(&footer);
        let page_obj_num = 6 + i * 2;
        let content_obj_num = page_obj_num + 1;
        objects.push(format!(
            "{page_obj_num} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R >> >> /Contents {content_obj_num} 0 R >>\nendobj\n"
        ));
        objects.push(format!(
            "{content_obj_num} 0 obj\n<< /Length {} >>\nstream\n{}endstream\nendobj\n",
            content.len(),
            content
        ));
    }

    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = vec![0usize];
    for obj in &objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj.as_bytes());
    }
    let xref_pos = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for off in offsets.iter().skip(1) {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );

    (pdf, page_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_paths_blocks_traversal() {
        assert_eq!(sanitize_relative_tex_path_clean("../chapters\\ch1.tex"), "chapters/ch1.tex");
        assert_eq!(sanitize_relative_tex_path_clean(""), "main.tex");
        assert_eq!(safe_basename("./sections/intro.tex"), "intro.tex");
    }

    #[test]
    fn percent_encode_encodes_spaces_and_slashes() {
        assert_eq!(percent_encode_component("ch 1/a.tex"), "ch%201%2Fa.tex");
    }

    #[test]
    fn build_args_supports_latexmk_and_xelatex() {
        let opts = CompilerOptions {
            interaction_mode: "nonstopmode".to_string(),
            compile_passes: "auto".to_string(),
            bibliography_tool: "auto".to_string(),
            output_format: "pdf".to_string(),
            file_line_error: true,
            halt_on_error: false,
            shell_escape: false,
            synctex: true,
            extra_args: "-recorder rm -rf".to_string(),
        };
        let args = build_compiler_cli_args("latexmk", "main.tex", &opts, "\\usepackage{xepersian}");
        assert!(args.contains(&"-xelatex".to_string()));
        assert!(args.contains(&"-synctex=1".to_string()));
        assert!(args.contains(&"-recorder".to_string()));
        assert!(!args.contains(&"rm".to_string()));
    }

    #[test]
    fn parse_diagnostics_extracts_errors_and_warnings() {
        let log = "./main.tex:12: Undefined control sequence.\nLaTeX Warning: Reference `eq:1` undefined on input line 19.\n";
        let diags = parse_native_tex_diagnostics(log, "xelatex", "pdf", false);
        assert_eq!(diags.len(), 2);
        assert_eq!(diags[0].level, "error");
        assert_eq!(diags[0].line, Some(12));
        assert_eq!(diags[1].level, "warning");
        assert_eq!(diags[1].line, Some(19));
    }

    #[test]
    fn minimal_pdf_has_valid_header_and_eof() {
        let (bytes, pages) = build_minimal_pdf_from_latex("Test Doc", "\\section{Intro}\nHello world");
        assert_eq!(pages, 1);
        assert!(bytes.starts_with(b"%PDF-1.4\n"));
        assert!(bytes.ends_with(b"%%EOF\n"));
    }

    #[test]
    fn synthetic_aux_includes_toc_and_citations() {
        let aux = generate_synthetic_aux_content("\\section{One}\\label{sec:one}\\cite{knuth84}", 2);
        assert!(aux.contains("\\contentsline {section}{One}"));
        assert!(aux.contains("\\newlabel{sec:one}"));
        assert!(aux.contains("\\bibcite{knuth84}{1}"));
        assert!(aux.contains("\\gdef\\@abspage@last{2}"));
    }
}
