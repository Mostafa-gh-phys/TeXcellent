use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, State};
use axum::http::{header, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use chrono::Utc;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Instant;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::app_state::AppState;
use crate::tex_engine::{
    apply_sanitized_tex_env, build_compiler_cli_args, build_minimal_pdf_from_latex,
    detect_local_tex_installation, extract_primary_tex_error, generate_synthetic_aux_content,
    get_artifact_mime_type, infer_project_compiler_mode, is_inspectable_text_artifact,
    parse_native_tex_diagnostics, percent_encode_component, resolve_bibliography_tool,
    resolve_pass_count, safe_basename, sanitize_relative_tex_path_clean, strip_latex_comments,
    CompilerOptions, ProjectFilePayload,
};

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/api/compiler/status", get(compiler_status))
        .route("/api/compiler/test", post(compiler_test))
        .route("/api/compile", post(compile_latex))
        .route("/api/pdf/open-external", post(open_pdf_external))
        .route("/api/pdf/:id", get(get_compiled_pdf).put(put_compiled_pdf))
        .route("/api/fonts/:name", get(get_system_font))
        .route("/api/compile/:id/artifact/:name", get(get_compiled_artifact))
        .route("/api/compile/:id/bundle", get(get_compiled_bundle))
        .route("/api/ai/status", get(ai_status))
        .route("/api/ai/image-to-latex", post(ai_image_to_latex))
        .route("/api/ai/local-proxy", post(ai_local_proxy))
        .route("/api/ai/transform-markup", post(ai_transform_markup))
        .route("/api/auth/github/url", get(github_auth_url))
        .route("/auth/callback", get(github_auth_callback))
        .route("/auth/callback/", get(github_auth_callback))
        .route("/api/github/repos", post(github_repos))
        .route("/api/github/push", post(github_push))
        .route("/api/github/pull", post(github_pull))
        .route("/api/github/create-repo", post(github_create_repo))
        .route("/api/github/publish-app", post(github_publish_app_notice))
        .route("/api/sync/overleaf", post(sync_overleaf))
        .route("/api/sync/easytex", post(sync_easytex))
        .fallback(get(serve_static))
        .layer(DefaultBodyLimit::max(25 * 1024 * 1024))
        .with_state(state)
}

async fn compiler_status(Query(params): Query<HashMap<String, String>>) -> impl IntoResponse {
    let custom_dir = params.get("customDir").cloned();
    let detected = tokio::task::spawn_blocking(move || {
        detect_local_tex_installation(custom_dir.as_deref())
    })
    .await
    .unwrap_or_else(|_| detect_local_tex_installation(None));
    Json(detected)
}

async fn compiler_test(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let mode = body
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("xelatex")
        .to_string();
    let custom_dir = body
        .get("customBinaryPath")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let remote_url = body
        .get("remoteEndpointUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    if !remote_url.is_empty() {
        return match state
            .http_client
            .request(reqwest::Method::OPTIONS, &remote_url)
            .send()
            .await
        {
            Ok(resp) => Json(json!({
                "connected": resp.status().as_u16() < 500,
                "message": format!("Remote endpoint responded with HTTP {}.", resp.status().as_u16()),
                "binaryPath": remote_url,
                "kpsewhichAvailable": false
            }))
            .into_response(),
            Err(err) => Json(json!({
                "connected": false,
                "message": format!("Remote compiler unreachable: {err}")
            }))
            .into_response(),
        };
    }

    let res = tokio::task::spawn_blocking(move || {
        let detected = detect_local_tex_installation(if custom_dir.is_empty() {
            None
        } else {
            Some(custom_dir.as_str())
        });
        let selected = detected
            .binaries
            .get(&mode)
            .and_then(|v| v.as_ref())
            .or_else(|| detected.binaries.values().find_map(|v| v.as_ref()));

        let Some(selected) = selected else {
            return json!({
                "connected": false,
                "message": format!("No local {mode} binary found in PATH or standard TeX Live / MiKTeX directories. Built-in fallback typesetter will be used.")
            });
        };

        let mut ver_cmd = Command::new(&selected.path);
        ver_cmd.arg("--version");
        let parent_dir = Path::new(&selected.path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut extra = vec![parent_dir];
        if let Some(bd) = &detected.detected_bin_dir {
            extra.push(bd.clone());
        }
        apply_sanitized_tex_env(&mut ver_cmd, &extra, None);

        let version_line = match ver_cmd.output() {
            Ok(out) => String::from_utf8_lossy(&out.stdout)
                .lines()
                .find(|l| !l.trim().is_empty())
                .map(|l| l.trim().to_string())
                .unwrap_or_else(|| selected.version.clone()),
            Err(_) => {
                return json!({
                    "connected": false,
                    "message": format!("Found {}, but executing --version failed.", selected.path),
                    "binaryPath": selected.path
                });
            }
        };

        let mut kpse_ok = false;
        if let Some(kpse) = detected.binaries.get("kpsewhich").and_then(|v| v.as_ref()) {
            let mut kc = Command::new(&kpse.path);
            kc.arg("article.cls");
            apply_sanitized_tex_env(&mut kc, &extra, None);
            if let Ok(out) = kc.output() {
                kpse_ok = out.status.success();
            }
        }

        json!({
            "connected": true,
            "message": format!(
                "Connected cleanly to {} ({version_line})",
                detected.detected_family.as_deref().unwrap_or("Local TeX")
            ),
            "binaryPath": selected.path,
            "versionBanner": version_line,
            "kpsewhichAvailable": kpse_ok
        })
    })
    .await
    .unwrap_or_else(|e| json!({ "connected": false, "message": format!("Connection test failed: {e}") }));

    Json(res).into_response()
}

fn count_pdf_pages_approx(bytes: &[u8]) -> usize {
    let re = Regex::new(r"/Type\s*/Page\b").unwrap();
    let count = re.find_iter(&String::from_utf8_lossy(bytes)).count();
    count.max(1)
}

fn build_generated_file_summaries(
    compile_id: &str,
    entries: &[(String, Vec<u8>, String)],
) -> Vec<Value> {
    entries
        .iter()
        .map(|(name, buf, _)| {
            json!({
                "name": name,
                "sizeBytes": buf.len(),
                "downloadUrl": format!("/api/compile/{compile_id}/artifact/{}", percent_encode_component(name)),
                "inspectable": is_inspectable_text_artifact(name)
            })
        })
        .collect()
}

async fn compile_latex(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let started = Instant::now();
    let project_name = body
        .get("projectName")
        .and_then(Value::as_str)
        .unwrap_or("Document")
        .to_string();
    let main_file_name = body
        .get("mainFileName")
        .and_then(Value::as_str)
        .unwrap_or("main.tex")
        .to_string();
    let mode = body
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("xelatex")
        .to_string();
    let custom_binary_path = body
        .get("customBinaryPath")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let remote_endpoint_url = body
        .get("remoteEndpointUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let opts = CompilerOptions {
        interaction_mode: body
            .get("interactionMode")
            .and_then(Value::as_str)
            .unwrap_or("nonstopmode")
            .to_string(),
        compile_passes: body
            .get("compilePasses")
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .to_string(),
        bibliography_tool: body
            .get("bibliographyTool")
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .to_string(),
        output_format: body
            .get("outputFormat")
            .and_then(Value::as_str)
            .unwrap_or("pdf")
            .to_string(),
        file_line_error: body
            .get("fileLineError")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        halt_on_error: body
            .get("haltOnError")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        shell_escape: body
            .get("shellEscape")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        synctex: body
            .get("synctex")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        extra_args: body
            .get("extraArgs")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    };

    let files: Vec<ProjectFilePayload> = body
        .get("files")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    let Some(main_file) = files
        .iter()
        .find(|f| f.name == main_file_name)
        .or_else(|| files.first())
        .cloned()
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "No TeX source files provided." })),
        )
            .into_response();
    };

    // A. Optional remote TeX endpoint
    if !remote_endpoint_url.is_empty() {
        let payload = json!({
            "mainFileName": main_file_name,
            "files": files,
            "mode": mode,
            "interactionMode": opts.interaction_mode,
            "compilePasses": opts.compile_passes,
            "bibliographyTool": opts.bibliography_tool,
            "outputFormat": opts.output_format,
            "synctex": opts.synctex,
            "shellEscape": opts.shell_escape
        });
        if let Ok(resp) = state
            .http_client
            .post(&remote_endpoint_url)
            .json(&payload)
            .send()
            .await
        {
            let is_pdf = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|h| h.to_str().ok())
                .map_or(false, |s| s.contains("application/pdf"));
            if resp.status().is_success() && is_pdf {
                if let Ok(bytes) = resp.bytes().await {
                    let pdf_vec = bytes.to_vec();
                    let compile_id = Uuid::new_v4().to_string();
                    let safe_pdf_name = Regex::new(r"(?i)\.tex$")
                        .unwrap()
                        .replace(&safe_basename(&main_file_name), ".pdf")
                        .to_string();
                    let job_base = safe_pdf_name
                        .strip_suffix(".pdf")
                        .unwrap_or("main")
                        .to_string();
                    let duration_ms = started.elapsed().as_millis() as u64;
                    let raw_log = format!(
                        "Compiled via remote compiler endpoint {remote_endpoint_url} in {duration_ms}ms."
                    );
                    let page_count = count_pdf_pages_approx(&pdf_vec);
                    let entries = vec![
                        (
                            safe_pdf_name.clone(),
                            pdf_vec.clone(),
                            "application/pdf".to_string(),
                        ),
                        (
                            format!("{job_base}.log"),
                            raw_log.as_bytes().to_vec(),
                            "text/plain; charset=utf-8".to_string(),
                        ),
                    ];
                    let summaries = build_generated_file_summaries(&compile_id, &entries);
                    state.store_pdf(compile_id.clone(), safe_pdf_name, pdf_vec);
                    state.store_artifacts(compile_id.clone(), job_base, entries);
                    return Json(json!({
                        "success": true,
                        "compileId": compile_id,
                        "pdfUrl": format!("/api/pdf/{compile_id}"),
                        "bundleDownloadUrl": format!("/api/compile/{compile_id}/bundle"),
                        "durationMs": duration_ms,
                        "pageCount": page_count,
                        "engineLabel": mode.to_ascii_uppercase(),
                        "distributionLabel": "Remote TeX Server",
                        "backendType": "remote-endpoint",
                        "rawLog": raw_log,
                        "diagnostics": [{ "level": "info", "message": "Compiled cleanly via remote TeX server." }],
                        "generatedFiles": summaries,
                        "timestamp": Utc::now().to_rfc3339()
                    }))
                    .into_response();
                }
            }
        }
    }

    // B. Native local TeX Live / MiKTeX / TinyTeX compilation
    let state_clone = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let detected = detect_local_tex_installation(if custom_binary_path.is_empty() {
            None
        } else {
            Some(custom_binary_path.as_str())
        });
        let tex_ext_re = Regex::new(r"(?i)\.(?:tex|sty|cls|ltx|def|cfg)$").unwrap();
        let combined_tex = files
            .iter()
            .filter(|f| tex_ext_re.is_match(&f.name))
            .map(|f| strip_latex_comments(&f.content))
            .collect::<Vec<_>>()
            .join("\n");

        let mut effective_mode = if mode == "latexmk" {
            "latexmk".to_string()
        } else {
            infer_project_compiler_mode(&files, &mode)
        };
        let mut native_cmd = detected
            .binaries
            .get(&effective_mode)
            .and_then(|v| v.as_ref())
            .map(|b| b.path.clone());

        if native_cmd.is_none() && effective_mode == "latexmk" {
            let needs_xe = Regex::new(r"(?i)\\usepackage(?:\[[^\]]*\])?\{[^}]*\b(?:xepersian|fontspec|polyglossia)\b[^}]*\}")
                .unwrap()
                .is_match(&combined_tex);
            let fallback = if needs_xe { "xelatex" } else { "pdflatex" };
            if let Some(info) = detected.binaries.get(fallback).and_then(|v| v.as_ref()) {
                effective_mode = fallback.to_string();
                native_cmd = Some(info.path.clone());
            }
        }

        if let Some(cmd_path) = native_cmd {
            let tmp_dir = match tempfile::Builder::new().prefix("texcellent-").tempdir() {
                Ok(d) => d,
                Err(e) => return json!({ "error": format!("Failed to create temp build directory: {e}") }),
            };
            let root = tmp_dir.path();

            for f in &files {
                let rel = sanitize_relative_tex_path_clean(&f.name);
                let target = root.join(&rel);
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Some(b64) = &f.binary_base64 {
                    let (_, clean_b64) = strip_data_url_prefix(b64, "");
                    if let Ok(raw_bytes) = BASE64.decode(clean_b64.trim()) {
                        let _ = std::fs::write(&target, raw_bytes);
                        continue;
                    }
                }
                let _ = std::fs::write(&target, f.content.as_bytes());
            }

            let safe_main_rel = sanitize_relative_tex_path_clean(&main_file_name);
            let main_rel_path = Path::new(&safe_main_rel);
            let compile_cwd = main_rel_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| root.join(p))
                .unwrap_or_else(|| root.to_path_buf());
            let main_base_name = safe_basename(&safe_main_rel);
            let job_base = Regex::new(r"(?i)\.tex$")
                .unwrap()
                .replace(&main_base_name, "")
                .to_string();
            let pdf_name = format!("{job_base}.pdf");

            let hint = if combined_tex.is_empty() {
                &main_file.content
            } else {
                &combined_tex
            };
            let args = build_compiler_cli_args(&effective_mode, &main_base_name, &opts, hint);
            let custom_out_dir = args
                .iter()
                .find_map(|a| a.strip_prefix("-output-directory="))
                .filter(|s| !s.trim().is_empty())
                .map(|s| {
                    let p = Path::new(s.trim());
                    if p.is_absolute() {
                        p.to_path_buf()
                    } else {
                        compile_cwd.join(p)
                    }
                });
            if let Some(ref out_dir) = custom_out_dir {
                let _ = std::fs::create_dir_all(out_dir);
            }
            let mut candidate_dirs: Vec<PathBuf> = Vec::new();
            if let Some(ref out_dir) = custom_out_dir {
                candidate_dirs.push(out_dir.clone());
            }
            if !candidate_dirs.iter().any(|d| d == &compile_cwd) {
                candidate_dirs.push(compile_cwd.clone());
            }
            if !candidate_dirs.iter().any(|d| d == root) {
                candidate_dirs.push(root.to_path_buf());
            }
            let bib_tool = resolve_bibliography_tool(hint, &files, &opts.bibliography_tool);
            let pass_count = resolve_pass_count(&effective_mode, &opts.compile_passes, hint, &bib_tool);

            let mut extra_dirs = Vec::new();
            if let Some(p) = Path::new(&cmd_path).parent() {
                extra_dirs.push(p.to_string_lossy().to_string());
            }
            if let Some(bd) = &detected.detected_bin_dir {
                extra_dirs.push(bd.clone());
            }

            let mut log_chunks: Vec<String> = Vec::new();
            let mut run_cmd = |bin: &str, cmd_args: &[String], label: &str| -> bool {
                let mut c = Command::new(bin);
                c.args(cmd_args).current_dir(&compile_cwd);
                apply_sanitized_tex_env(&mut c, &extra_dirs, Some(root));
                match c.output() {
                    Ok(out) => {
                        let so = String::from_utf8_lossy(&out.stdout).trim().to_string();
                        let se = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        if !so.is_empty() {
                            log_chunks.push(format!("--- {label} ---\n{so}"));
                        }
                        if !se.is_empty() {
                            log_chunks.push(se);
                        }
                        out.status.success()
                    }
                    Err(e) => {
                        log_chunks.push(format!("Failed to execute {label}: {e}"));
                        false
                    }
                }
            };

            let mut last_pass_ok = run_cmd(&cmd_path, &args, &format!("{effective_mode} (pass 1)"));
            let has_pdf = || candidate_dirs.iter().any(|d| d.join(&pdf_name).is_file());
            let produced_after_pass1 = last_pass_ok || has_pdf();

            if produced_after_pass1 && bib_tool != "none" && effective_mode != "latexmk" {
                if let Some(bib_info) = detected.binaries.get(&bib_tool).and_then(|v| v.as_ref()) {
                    run_cmd(&bib_info.path, &[job_base.clone()], &bib_tool);
                }
            }

            for p in 2..=pass_count {
                if !produced_after_pass1 {
                    break;
                }
                last_pass_ok = run_cmd(&cmd_path, &args, &format!("{effective_mode} (pass {p})"));
            }

            if last_pass_ok && effective_mode == "latex" && opts.output_format == "pdf" {
                let dvi_base = custom_out_dir.as_deref().unwrap_or(&compile_cwd);
                let dvi_path = dvi_base.join(format!("{job_base}.dvi"));
                if dvi_path.is_file() {
                    if let Some(dvipdf) = detected.binaries.get("dvipdfmx").and_then(|v| v.as_ref()) {
                        run_cmd(
                            &dvipdf.path,
                            &[dvi_path.to_string_lossy().to_string()],
                            "dvipdfmx",
                        );
                    }
                }
            }

            let artifact_re = Regex::new(
                r"(?i)\.(?:pdf|dvi|xdv|synctex\.gz|aux|bbl|blg|bcf|run\.xml|toc|out|lof|lot|nav|snm|vrb|fls|log)$",
            )
            .unwrap();
            let mut entries: Vec<(String, Vec<u8>, String)> = Vec::new();
            let mut seen = HashSet::new();
            for dir in &candidate_dirs {
                if let Ok(rd) = std::fs::read_dir(dir) {
                    for entry in rd.flatten() {
                        let p = entry.path();
                        if p.is_file() {
                            let name = entry.file_name().to_string_lossy().to_string();
                            if artifact_re.is_match(&name) && seen.insert(name.clone()) {
                                if let Ok(buf) = std::fs::read(&p) {
                                    entries.push((
                                        name.clone(),
                                        buf,
                                        get_artifact_mime_type(&name).to_string(),
                                    ));
                                }
                            }
                        }
                    }
                }
            }

            let dot_log = candidate_dirs
                .iter()
                .find_map(|d| std::fs::read_to_string(d.join(format!("{job_base}.log"))).ok())
                .unwrap_or_default();
            if !dot_log.is_empty() {
                let tail: String = dot_log
                    .chars()
                    .rev()
                    .take(4000)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                log_chunks.push(format!("--- {job_base}.log (tail) ---\n{tail}"));
            }
            let combined_log = log_chunks.join("\n\n").trim().to_string();
            let parse_source = if dot_log.is_empty() { &combined_log } else { &dot_log };
            let diagnostics = parse_native_tex_diagnostics(
                parse_source,
                &effective_mode,
                &opts.output_format,
                last_pass_ok,
            );

            let dist_title = format!(
                "{} ({})",
                detected.detected_family.as_deref().unwrap_or("Local TeX"),
                safe_basename(&cmd_path)
            );
            let compile_id = Uuid::new_v4().to_string();
            if entries.is_empty() {
                entries.push((
                    format!("{job_base}.log"),
                    combined_log.as_bytes().to_vec(),
                    "text/plain; charset=utf-8".to_string(),
                ));
            }
            let summaries = build_generated_file_summaries(&compile_id, &entries);
            let pdf_bytes = candidate_dirs
                .iter()
                .find_map(|d| std::fs::read(d.join(&pdf_name)).ok());
            let duration_ms = started.elapsed().as_millis() as u64;

            if let Some(pdf_vec) = pdf_bytes {
                let page_count = count_pdf_pages_approx(&pdf_vec);
                state_clone.store_pdf(compile_id.clone(), pdf_name, pdf_vec);
                state_clone.store_artifacts(compile_id.clone(), job_base, entries);
                let final_diags = if diagnostics.is_empty() {
                    serde_json::to_value(vec![json!({
                        "level": "info",
                        "message": format!("Compiled cleanly via {cmd_path} ({} output files)", summaries.len())
                    })])
                    .unwrap()
                } else {
                    serde_json::to_value(&diagnostics).unwrap()
                };
                return json!({
                    "success": last_pass_ok,
                    "compileId": compile_id,
                    "pdfUrl": format!("/api/pdf/{compile_id}"),
                    "bundleDownloadUrl": format!("/api/compile/{compile_id}/bundle"),
                    "durationMs": duration_ms,
                    "pageCount": page_count,
                    "engineLabel": effective_mode.to_ascii_uppercase(),
                    "distributionLabel": dist_title,
                    "backendType": "native-binary",
                    "rawLog": combined_log,
                    "diagnostics": final_diags,
                    "generatedFiles": summaries,
                    "timestamp": Utc::now().to_rfc3339()
                });
            }

            let primary_err = extract_primary_tex_error(&combined_log, &effective_mode, &opts.output_format);
            state_clone.store_artifacts(compile_id.clone(), job_base, entries);
            let final_diags = if diagnostics.is_empty() {
                json!([{ "level": "error", "message": primary_err }])
            } else {
                serde_json::to_value(&diagnostics).unwrap()
            };
            return json!({
                "success": false,
                "compileId": compile_id,
                "pdfUrl": "",
                "bundleDownloadUrl": format!("/api/compile/{compile_id}/bundle"),
                "durationMs": duration_ms,
                "pageCount": 0,
                "engineLabel": effective_mode.to_ascii_uppercase(),
                "distributionLabel": dist_title,
                "backendType": "native-binary",
                "rawLog": combined_log,
                "diagnostics": final_diags,
                "generatedFiles": summaries,
                "timestamp": Utc::now().to_rfc3339()
            });
        }

        // C. Built-in pure-Rust fallback PDF 1.4 preview when no local TeX is installed
        let (pdf_vec, page_count) = build_minimal_pdf_from_latex(&project_name, &main_file.content);
        let compile_id = Uuid::new_v4().to_string();
        let pdf_name = Regex::new(r"(?i)\.tex$")
            .unwrap()
            .replace(&safe_basename(&main_file.name), ".pdf")
            .to_string();
        let job_base = pdf_name.strip_suffix(".pdf").unwrap_or("main").to_string();
        let duration_ms = started.elapsed().as_millis().max(12) as u64;
        let aux_content = generate_synthetic_aux_content(&main_file.content, page_count);
        let raw_log = format!(
            "TeXcellent Rust Built-in Fallback — Engine: {}\nNo local TeX Live / MiKTeX binary detected; generated basic preview PDF.\nOutput written on {pdf_name} ({page_count} page(s)) in {duration_ms}ms.",
            effective_mode.to_ascii_uppercase()
        );
        let entries = vec![
            (pdf_name.clone(), pdf_vec.clone(), "application/pdf".to_string()),
            (
                format!("{job_base}.aux"),
                aux_content.into_bytes(),
                "text/plain; charset=utf-8".to_string(),
            ),
            (
                format!("{job_base}.log"),
                raw_log.as_bytes().to_vec(),
                "text/plain; charset=utf-8".to_string(),
            ),
        ];
        let summaries = build_generated_file_summaries(&compile_id, &entries);
        state_clone.store_pdf(compile_id.clone(), pdf_name, pdf_vec);
        state_clone.store_artifacts(compile_id.clone(), job_base, entries);

        json!({
            "success": true,
            "compileId": compile_id,
            "pdfUrl": format!("/api/pdf/{compile_id}"),
            "bundleDownloadUrl": format!("/api/compile/{compile_id}/bundle"),
            "durationMs": duration_ms,
            "pageCount": page_count,
            "engineLabel": effective_mode.to_ascii_uppercase(),
            "distributionLabel": "Built-in Typesetter (Rust)",
            "backendType": "built-in-typesetter",
            "rawLog": raw_log,
            "diagnostics": [{
                "level": "warning",
                "message": "No local TeX Live / MiKTeX installation detected. Showing basic fallback PDF; install TeX Live or MiKTeX for full LaTeX/XePersian typesetting."
            }],
            "generatedFiles": summaries,
            "timestamp": Utc::now().to_rfc3339()
        })
    })
    .await
    .unwrap_or_else(|e| json!({ "error": format!("Compile task failed: {e}") }));

    if result.get("error").is_some() {
        (StatusCode::INTERNAL_SERVER_ERROR, Json(result)).into_response()
    } else {
        Json(result).into_response()
    }
}

async fn get_compiled_pdf(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    match state.get_pdf(&id) {
        Some(entry) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/pdf")
            .header(header::CACHE_CONTROL, "no-store")
            .header(
                header::CONTENT_DISPOSITION,
                format!("inline; filename=\"{}\"", entry.filename),
            )
            .body(Body::from(entry.buffer))
            .unwrap(),
        None => (
            StatusCode::NOT_FOUND,
            "Compiled PDF expired or not found. Please recompile.",
        )
            .into_response(),
    }
}

async fn put_compiled_pdf(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> impl IntoResponse {
    if body.len() < 16 || !body.starts_with(b"%PDF-") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid PDF payload." })),
        )
            .into_response();
    }
    if state.replace_pdf_and_artifact(&id, body.to_vec()) {
        Json(json!({
            "success": true,
            "pdfUrl": format!("/api/pdf/{id}"),
            "sizeBytes": body.len()
        }))
        .into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Compiled PDF entry not found." })),
        )
            .into_response()
    }
}

async fn open_pdf_external(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let compile_id = body
        .get("compileId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let raw_filename = body
        .get("filename")
        .and_then(Value::as_str)
        .unwrap_or("document.pdf");
    let mut safe_name = safe_basename(raw_filename);
    if !safe_name.to_ascii_lowercase().ends_with(".pdf") {
        safe_name.push_str(".pdf");
    }

    let pdf_bytes: Option<Vec<u8>> = if let Some(b64) = body
        .get("pdfBase64")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let clean = b64.rsplit_once(',').map(|(_, d)| d).unwrap_or(b64);
        BASE64.decode(clean.trim()).ok()
    } else if !compile_id.is_empty() {
        state.get_pdf(compile_id).map(|e| e.buffer)
    } else {
        None
    };

    let Some(bytes) = pdf_bytes else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "No compiled PDF available to open externally." })),
        )
            .into_response();
    };

    let out_dir = std::env::temp_dir().join("texcellent-preview");
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed to prepare preview folder: {e}") })),
        )
            .into_response();
    }
    let out_path = out_dir.join(&safe_name);
    if let Err(e) = std::fs::write(&out_path, &bytes) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed to write preview PDF: {e}") })),
        )
            .into_response();
    }

    #[cfg(target_os = "windows")]
    let spawn_res = {
        let target = out_path.to_string_lossy().to_string();
        Command::new("cmd").args(["/C", "start", "", &target]).spawn()
    };

    #[cfg(target_os = "macos")]
    let spawn_res = Command::new("open").arg(&out_path).spawn();

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let spawn_res = Command::new("xdg-open").arg(&out_path).spawn();

    match spawn_res {
        Ok(_) => Json(json!({
            "success": true,
            "path": out_path.to_string_lossy().to_string()
        }))
        .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed to launch system PDF viewer: {e}") })),
        )
            .into_response(),
    }
}

async fn get_system_font(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> impl IntoResponse {
    let safe_name = safe_basename(&name);
    let system_candidates: &[&str] = match safe_name.as_str() {
        "DejaVuSans.ttf" => &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "C:\\Windows\\Fonts\\arial.ttf",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
        ],
        "DejaVuSans-Bold.ttf" => &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
            "C:\\Windows\\Fonts\\arialbd.ttf",
            "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        ],
        "DejaVuSansMono.ttf" => &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
            "C:\\Windows\\Fonts\\consola.ttf",
        ],
        "NotoSansArabic-Regular.ttf" => &[
            "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoNaskhArabic-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "C:\\Windows\\Fonts\\tahoma.ttf",
        ],
        "NotoSansArabic-Bold.ttf" => &[
            "/usr/share/fonts/truetype/noto/NotoSansArabic-Bold.ttf",
            "/usr/share/fonts/truetype/noto/NotoNaskhArabic-Bold.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "C:\\Windows\\Fonts\\tahomabd.ttf",
        ],
        _ => return (StatusCode::NOT_FOUND, "Font not allowed").into_response(),
    };

    if let Some(dist_root) = &state.dist_dir {
        let bundled = dist_root.join("fonts").join(&safe_name);
        if bundled.is_file() {
            if let Ok(bytes) = tokio::fs::read(&bundled).await {
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "font/ttf")
                    .header(header::CACHE_CONTROL, "public, max-age=86400")
                    .body(Body::from(bytes))
                    .unwrap();
            }
        }
    }

    for candidate in system_candidates {
        let p = Path::new(candidate);
        if p.is_file() {
            if let Ok(bytes) = tokio::fs::read(p).await {
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "font/ttf")
                    .header(header::CACHE_CONTROL, "public, max-age=86400")
                    .body(Body::from(bytes))
                    .unwrap();
            }
        }
    }

    (StatusCode::NOT_FOUND, "Font not found").into_response()
}

async fn get_compiled_artifact(
    State(state): State<AppState>,
    AxumPath((id, name)): AxumPath<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let safe = safe_basename(&name);
    match state.get_artifact(&id, &safe) {
        Some(file) => {
            let disp = if query.get("inline").map(String::as_str) == Some("1") {
                "inline"
            } else {
                "attachment"
            };
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, file.mime_type)
                .header(header::CACHE_CONTROL, "no-store")
                .header(
                    header::CONTENT_DISPOSITION,
                    format!("{disp}; filename=\"{safe}\""),
                )
                .body(Body::from(file.buffer))
                .unwrap()
        }
        None => (
            StatusCode::NOT_FOUND,
            "Compiled artifact expired or not found. Please compile again.",
        )
            .into_response(),
    }
}

async fn get_compiled_bundle(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    let Some(bag) = state.get_artifact_bag(&id) else {
        return (
            StatusCode::NOT_FOUND,
            "Compiled output bundle expired or not found.",
        )
            .into_response();
    };
    if bag.files.is_empty() {
        return (
            StatusCode::NOT_FOUND,
            "Compiled output bundle expired or not found.",
        )
            .into_response();
    }

    let cursor = Cursor::new(Vec::<u8>::new());
    let mut writer = ZipWriter::new(cursor);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for name in &bag.order {
        if let Some(file) = bag.files.get(name) {
            if writer.start_file(name, options).is_ok() {
                let _ = writer.write_all(&file.buffer);
            }
        }
    }
    match writer.finish() {
        Ok(finished) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/zip")
            .header(header::CACHE_CONTROL, "no-store")
            .header(
                header::CONTENT_DISPOSITION,
                format!(
                    "attachment; filename=\"{}-outputs.zip\"",
                    if bag.job_base.is_empty() {
                        "texcellent"
                    } else {
                        &bag.job_base
                    }
                ),
            )
            .body(Body::from(finished.into_inner()))
            .unwrap(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to build output ZIP: {e}"),
        )
            .into_response(),
    }
}

async fn ai_status() -> impl IntoResponse {
    Json(json!({
        "onlineConfigured": std::env::var("GEMINI_API_KEY")
            .map(|k| !k.trim().is_empty())
            .unwrap_or(false)
    }))
}

async fn ai_image_to_latex(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let api_key = match std::env::var("GEMINI_API_KEY") {
        Ok(k) if !k.trim().is_empty() => k,
        _ => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "error": "GEMINI_API_KEY is not configured in environment variables."
                })),
            )
                .into_response();
        }
    };

    let raw_img = body
        .get("imageBase64")
        .and_then(Value::as_str)
        .unwrap_or("");
    if raw_img.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing imageBase64 payload." })),
        )
            .into_response();
    }
    let default_mime = body
        .get("mimeType")
        .and_then(Value::as_str)
        .unwrap_or("image/png");
    let task_mode = body.get("taskMode").and_then(Value::as_str).unwrap_or("auto");
    let compiler_mode = body
        .get("compilerMode")
        .and_then(Value::as_str)
        .unwrap_or("xelatex");

    let (resolved_mime, clean_b64) = strip_data_url_prefix(raw_img, default_mime);
    let prompt = format!(
        "Convert the attached image into clean, accurate, ready-to-compile LaTeX code.\nTarget compiler: {compiler_mode}. Conversion focus: {task_mode}.\nIf the image contains Persian/Arabic text, preserve exact Unicode Persian/Arabic text and wrap inline Latin words with \\lr{{...}} when appropriate.\nOutput strictly valid JSON with keys: latex (string), packages (string[]), explanation (string)."
    );

    let url = "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent";
    let req_body = json!({
        "contents": [{
            "parts": [
                { "inline_data": { "mime_type": resolved_mime, "data": clean_b64 } },
                { "text": prompt }
            ]
        }],
        "generationConfig": {
            "responseMimeType": "application/json"
        }
    });

    match state
        .http_client
        .post(url)
        .header("x-goog-api-key", api_key)
        .json(&req_body)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let val: Value = resp.json().await.unwrap_or_default();
            let text = val
                .pointer("/candidates/0/content/parts/0/text")
                .and_then(Value::as_str)
                .unwrap_or("{}");
            let parsed: Value = serde_json::from_str(text).unwrap_or_else(|_| json!({ "latex": text }));
            Json(json!({
                "latex": parsed.get("latex").and_then(Value::as_str).unwrap_or(""),
                "packages": parsed.get("packages").cloned().unwrap_or_else(|| json!([])),
                "explanation": parsed.get("explanation").and_then(Value::as_str).unwrap_or("Transcribed with Gemini Vision."),
                "provider": "online-gemini"
            }))
            .into_response()
        }
        Ok(resp) => {
            let status = resp.status();
            let txt = resp.text().await.unwrap_or_default();
            (
                StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
                Json(json!({ "error": txt })),
            )
                .into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": format!("Failed to reach Gemini API: {e}") })),
        )
            .into_response(),
    }
}

async fn ai_local_proxy(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let endpoint = body
        .get("endpointUrl")
        .and_then(Value::as_str)
        .unwrap_or("");
    let model = body
        .get("modelName")
        .and_then(Value::as_str)
        .unwrap_or("qwen2.5vl");
    let raw_img = body
        .get("imageBase64")
        .and_then(Value::as_str)
        .unwrap_or("");
    if endpoint.is_empty() || raw_img.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Local endpoint URL and imageBase64 are required." })),
        )
            .into_response();
    }
    let default_mime = body
        .get("mimeType")
        .and_then(Value::as_str)
        .unwrap_or("image/png");
    let prompt = body
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or("Transcribe the mathematical formula, table, or text in this image into clean LaTeX code. Return only LaTeX.");
    let (resolved_mime, clean_b64) = strip_data_url_prefix(raw_img, default_mime);
    let is_openai = endpoint.contains("/v1/chat/completions");
    let payload = if is_openai {
        json!({
            "model": model,
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "text", "text": prompt },
                    { "type": "image_url", "image_url": { "url": format!("data:{resolved_mime};base64,{clean_b64}") } }
                ]
            }]
        })
    } else {
        json!({
            "model": model,
            "prompt": prompt,
            "images": [clean_b64],
            "stream": false
        })
    };

    match state.http_client.post(endpoint).json(&payload).send().await {
        Ok(resp) if resp.status().is_success() => {
            let data: Value = resp.json().await.unwrap_or_default();
            let raw = if is_openai {
                data.pointer("/choices/0/message/content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            } else {
                data.get("response").and_then(Value::as_str).unwrap_or("")
            };
            let cleaned = strip_code_fences(raw);
            Json(json!({
                "latex": cleaned,
                "packages": ["amsmath"],
                "explanation": format!("Transcribed using local model ({model})."),
                "provider": "local-model"
            }))
            .into_response()
        }
        Ok(resp) => {
            let code = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            (
                StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
                Json(json!({ "error": format!("Local model server returned {code}: {text}") })),
            )
                .into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": format!("Could not reach local inference server: {e}") })),
        )
            .into_response(),
    }
}

async fn ai_transform_markup(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let content = body.get("content").and_then(Value::as_str).unwrap_or("");
    if content.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Input content is required." })),
        )
            .into_response();
    }
    let direction = body
        .get("direction")
        .and_then(Value::as_str)
        .unwrap_or("md-to-latex");
    let provider = body
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("online");
    let include_preamble = body
        .get("includePreamble")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let instruction = if direction == "md-to-latex" {
        format!(
            "Convert the following Markdown into clean, idiomatic LaTeX{}. Return ONLY the converted LaTeX without markdown fences.",
            if include_preamble {
                " including a full \\documentclass preamble"
            } else {
                " body snippet without \\documentclass"
            }
        )
    } else {
        "Convert the following LaTeX source into clean GitHub-Flavored Markdown with $...$ and $$...$$ math blocks. Return ONLY the Markdown.".to_string()
    };

    if provider == "local" {
        let endpoint = body
            .get("endpointUrl")
            .and_then(Value::as_str)
            .unwrap_or("");
        let model = body
            .get("modelName")
            .and_then(Value::as_str)
            .unwrap_or("qwen2.5");
        if endpoint.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Local model endpoint URL is required." })),
            )
                .into_response();
        }
        let is_openai = endpoint.contains("/v1/chat/completions");
        let payload = if is_openai {
            json!({ "model": model, "messages": [{ "role": "user", "content": format!("{instruction}\n\n{content}") }] })
        } else {
            json!({ "model": model, "prompt": format!("{instruction}\n\n{content}"), "stream": false })
        };
        return match state.http_client.post(endpoint).json(&payload).send().await {
            Ok(resp) if resp.status().is_success() => {
                let data: Value = resp.json().await.unwrap_or_default();
                let raw = if is_openai {
                    data.pointer("/choices/0/message/content")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                } else {
                    data.get("response").and_then(Value::as_str).unwrap_or("")
                };
                Json(json!({ "output": strip_code_fences(raw), "provider": "local-model" }))
                    .into_response()
            }
            Ok(resp) => (
                StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
                Json(json!({ "error": format!("Local model returned {}", resp.status().as_u16()) })),
            )
                .into_response(),
            Err(e) => (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response(),
        };
    }

    let api_key = match std::env::var("GEMINI_API_KEY") {
        Ok(k) if !k.trim().is_empty() => k,
        _ => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "error": "GEMINI_API_KEY is not configured. Use the instant offline converter or configure a Gemini API key."
                })),
            )
                .into_response();
        }
    };
    let req_body = json!({
        "contents": [{ "parts": [{ "text": format!("{instruction}\n\n{content}") }] }]
    });
    match state
        .http_client
        .post("https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent")
        .header("x-goog-api-key", api_key)
        .json(&req_body)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let val: Value = resp.json().await.unwrap_or_default();
            let text = val
                .pointer("/candidates/0/content/parts/0/text")
                .and_then(Value::as_str)
                .unwrap_or("");
            Json(json!({ "output": strip_code_fences(text), "provider": "online-gemini" }))
                .into_response()
        }
        Ok(resp) => (
            StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
            Json(json!({ "error": resp.text().await.unwrap_or_default() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn github_auth_url() -> impl IntoResponse {
    let client_id = std::env::var("GITHUB_CLIENT_ID").unwrap_or_default();
    let app_url = std::env::var("APP_URL").unwrap_or_else(|_| "http://127.0.0.1:3000".to_string());
    let redirect_uri = format!("{}/auth/callback", app_url.trim_end_matches('/'));
    if client_id.trim().is_empty() {
        return Json(json!({
            "configured": false,
            "redirectUri": redirect_uri,
            "message": "GITHUB_CLIENT_ID not set; you can connect immediately using a GitHub Personal Access Token."
        }));
    }
    let state = Uuid::new_v4().simple().to_string();
    let url = format!(
        "https://github.com/login/oauth/authorize?client_id={}&redirect_uri={}&scope=repo%20read%3Auser&state={state}",
        percent_encode_component(&client_id),
        percent_encode_component(&redirect_uri)
    );
    Json(json!({ "configured": true, "url": url, "redirectUri": redirect_uri }))
}

async fn github_auth_callback(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let code = query.get("code").cloned().unwrap_or_default();
    let client_id = std::env::var("GITHUB_CLIENT_ID").unwrap_or_default();
    let client_secret = std::env::var("GITHUB_CLIENT_SECRET").unwrap_or_default();
    if code.is_empty() || client_id.is_empty() || client_secret.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Html("<p>Missing OAuth code or GitHub OAuth credentials.</p>".to_string()),
        )
            .into_response();
    }

    let token_res = state
        .http_client
        .post("https://github.com/login/oauth/access_token")
        .header("Accept", "application/json")
        .json(&json!({
            "client_id": client_id,
            "client_secret": client_secret,
            "code": code
        }))
        .send()
        .await;
    let Ok(resp) = token_res else {
        return (
            StatusCode::BAD_GATEWAY,
            Html("<p>GitHub OAuth token exchange failed.</p>".to_string()),
        )
            .into_response();
    };
    let token_json: Value = resp.json().await.unwrap_or_default();
    let Some(access_token) = token_json.get("access_token").and_then(Value::as_str) else {
        return (
            StatusCode::BAD_REQUEST,
            Html("<p>GitHub OAuth token exchange failed.</p>".to_string()),
        )
            .into_response();
    };

    let username = match state
        .http_client
        .get("https://api.github.com/user")
        .header("Authorization", format!("Bearer {access_token}"))
        .send()
        .await
    {
        Ok(u) => u
            .json::<Value>()
            .await
            .ok()
            .and_then(|v| v.get("login").and_then(Value::as_str).map(ToString::to_string))
            .unwrap_or_else(|| "github-user".to_string()),
        Err(_) => "github-user".to_string(),
    };
    let session_key = Uuid::new_v4().to_string();
    state.store_oauth_session(session_key.clone(), access_token.to_string(), username.clone());
    let sk_json = serde_json::to_string(&session_key).unwrap_or_else(|_| "\"\"".to_string());
    let un_json = serde_json::to_string(&username).unwrap_or_else(|_| "\"\"".to_string());
    Html(format!(
        "<html><body><script>if(window.opener){{window.opener.postMessage({{type:'OAUTH_AUTH_SUCCESS',provider:'github',sessionKey:{sk_json},username:{un_json}}},'*');window.close();}}else{{window.location.href='/';}}</script><p>GitHub connected. You may close this window.</p></body></html>"
    ))
    .into_response()
}

async fn github_repos(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let Some(token) = state.resolve_github_token(
        body.get("token").and_then(Value::as_str),
        body.get("sessionKey").and_then(Value::as_str),
    ) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "GitHub token is required." })),
        )
            .into_response();
    };

    let user_fut = state
        .http_client
        .get("https://api.github.com/user")
        .header("Authorization", format!("Bearer {token}"))
        .send();
    let repos_fut = state
        .http_client
        .get("https://api.github.com/user/repos?sort=updated&per_page=30")
        .header("Authorization", format!("Bearer {token}"))
        .send();
    let (user_res, repos_res) = tokio::join!(user_fut, repos_fut);

    let Ok(u_resp) = user_res else {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "GitHub lookup failed." })),
        )
            .into_response();
    };
    if !u_resp.status().is_success() {
        return (
            StatusCode::from_u16(u_resp.status().as_u16()).unwrap_or(StatusCode::UNAUTHORIZED),
            Json(json!({ "error": "Invalid GitHub credentials." })),
        )
            .into_response();
    }
    let user_json: Value = u_resp.json().await.unwrap_or_default();
    let username = user_json
        .get("login")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let repos_arr = match repos_res {
        Ok(r) if r.status().is_success() => r.json::<Value>().await.unwrap_or_else(|_| json!([])),
        _ => json!([]),
    };
    let mapped: Vec<Value> = repos_arr
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|r| {
                    json!({
                        "fullName": r.get("full_name").and_then(Value::as_str).unwrap_or(""),
                        "defaultBranch": r.get("default_branch").and_then(Value::as_str).unwrap_or("main"),
                        "isPrivate": r.get("private").and_then(Value::as_bool).unwrap_or(false)
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Json(json!({ "username": username, "repos": mapped })).into_response()
}

async fn github_push(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let Some(token) = state.resolve_github_token(
        body.get("token").and_then(Value::as_str),
        body.get("sessionKey").and_then(Value::as_str),
    ) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "GitHub token and repository (owner/repo) are required." })),
        )
            .into_response();
    };
    let repo = body.get("repo").and_then(Value::as_str).unwrap_or("");
    if repo.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "GitHub token and repository (owner/repo) are required." })),
        )
            .into_response();
    }
    let branch = body.get("branch").and_then(Value::as_str).unwrap_or("main");
    let base_path = body
        .get("basePath")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_matches('/');
    let commit_msg = body
        .get("commitMessage")
        .and_then(Value::as_str)
        .unwrap_or("Sync LaTeX project from TeXcellent");
    let files: Vec<ProjectFilePayload> = body
        .get("files")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    let mut results = Vec::new();
    for file in files {
        let rel = if base_path.is_empty() {
            file.name.clone()
        } else {
            format!("{base_path}/{}", file.name)
        };
        let encoded = percent_encode_component(&rel).replace("%2F", "/");
        let api_url = format!("https://api.github.com/repos/{repo}/contents/{encoded}");
        let existing_sha = match state
            .http_client
            .get(format!("{api_url}?ref={}", percent_encode_component(branch)))
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v.get("sha").and_then(Value::as_str).map(ToString::to_string)),
            _ => None,
        };
        let mut payload = json!({
            "message": format!("{commit_msg} ({})", file.name),
            "content": BASE64.encode(file.content.as_bytes()),
            "branch": branch
        });
        if let Some(sha) = &existing_sha {
            payload["sha"] = json!(sha);
        }
        match state
            .http_client
            .put(&api_url)
            .header("Authorization", format!("Bearer {token}"))
            .json(&payload)
            .send()
            .await
        {
            Ok(put_resp) if put_resp.status().is_success() => {
                results.push(json!({
                    "file": rel,
                    "status": if existing_sha.is_some() { "updated" } else { "created" }
                }));
            }
            Ok(put_resp) => {
                let code = put_resp.status().as_u16();
                let err_txt = put_resp.text().await.unwrap_or_default();
                return (
                    StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
                    Json(json!({ "error": format!("Failed to push {rel}: {err_txt}") })),
                )
                    .into_response();
            }
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": e.to_string() })),
                )
                    .into_response();
            }
        }
    }

    Json(json!({
        "success": true,
        "repo": repo,
        "branch": branch,
        "syncedFiles": results,
        "timestamp": Utc::now().to_rfc3339()
    }))
    .into_response()
}

async fn github_pull(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let Some(token) = state.resolve_github_token(
        body.get("token").and_then(Value::as_str),
        body.get("sessionKey").and_then(Value::as_str),
    ) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "GitHub token and repository are required." })),
        )
            .into_response();
    };
    let repo = body.get("repo").and_then(Value::as_str).unwrap_or("");
    if repo.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "GitHub token and repository are required." })),
        )
            .into_response();
    }
    let branch = body.get("branch").and_then(Value::as_str).unwrap_or("main");
    let base_path = body
        .get("basePath")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_matches('/');
    let list_url = format!(
        "https://api.github.com/repos/{repo}/contents/{base_path}?ref={}",
        percent_encode_component(branch)
    );
    let resp = match state
        .http_client
        .get(&list_url)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": format!("GitHub pull failed: {e}") })),
            )
                .into_response();
        }
    };
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let err_txt = resp.text().await.unwrap_or_default();
        return (
            StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
            Json(json!({ "error": format!("GitHub pull failed: {err_txt}") })),
        )
            .into_response();
    }
    let items: Vec<Value> = resp.json().await.unwrap_or_default();
    let tex_re = Regex::new(r"(?i)\.(?:tex|bib|sty|cls)$").unwrap();
    let mut pulled = Vec::new();
    for item in items {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        let name = item.get("name").and_then(Value::as_str).unwrap_or("");
        let dl = item
            .get("download_url")
            .and_then(Value::as_str)
            .unwrap_or("");
        if kind == "file" && tex_re.is_match(name) && !dl.is_empty() {
            if let Ok(cr) = state.http_client.get(dl).send().await {
                if cr.status().is_success() {
                    if let Ok(content) = cr.text().await {
                        let lang = if name.ends_with(".bib") {
                            "bibtex"
                        } else if name.ends_with(".sty") || name.ends_with(".cls") {
                            "style"
                        } else {
                            "latex"
                        };
                        pulled.push(json!({
                            "id": format!("gh-{name}-{}", Uuid::new_v4().simple()),
                            "name": name,
                            "content": content,
                            "language": lang,
                            "updatedAt": Utc::now().to_rfc3339()
                        }));
                    }
                }
            }
        }
    }
    Json(json!({
        "success": true,
        "files": pulled,
        "timestamp": Utc::now().to_rfc3339()
    }))
    .into_response()
}

async fn github_create_repo(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let Some(token) = state.resolve_github_token(
        body.get("token").and_then(Value::as_str),
        body.get("sessionKey").and_then(Value::as_str),
    ) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "GitHub token is required to create a repository." })),
        )
            .into_response();
    };
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("TeXcellent")
        .trim();
    let description = body
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("TeXcellent — Bilingual LaTeX Studio");
    let is_private = body
        .get("isPrivate")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    match state
        .http_client
        .post("https://api.github.com/user/repos")
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({
            "name": name,
            "description": description,
            "private": is_private,
            "auto_init": true
        }))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let data: Value = resp.json().await.unwrap_or_default();
            Json(json!({
                "success": true,
                "fullName": data.get("full_name").and_then(Value::as_str).unwrap_or(""),
                "defaultBranch": data.get("default_branch").and_then(Value::as_str).unwrap_or("main"),
                "htmlUrl": data.get("html_url").and_then(Value::as_str).unwrap_or("")
            }))
            .into_response()
        }
        Ok(resp) => {
            let code = resp.status().as_u16();
            let data: Value = resp.json().await.unwrap_or_default();
            let msg = data
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Failed to create GitHub repository.");
            (
                StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
                Json(json!({ "error": msg })),
            )
                .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn github_publish_app_notice() -> impl IntoResponse {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": "Publishing app source from disk is only available from the source/web development server. Use GitHub Push to sync your LaTeX projects."
        })),
    )
}

async fn sync_overleaf(Json(body): Json<Value>) -> impl IntoResponse {
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("push")
        .to_string();
    let project_id = body
        .get("projectId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let git_token = body
        .get("gitToken")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let custom_host = body
        .get("customHost")
        .and_then(Value::as_str)
        .unwrap_or("https://git.overleaf.com")
        .to_string();
    let files: Vec<ProjectFilePayload> = body
        .get("files")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    if project_id.is_empty() || git_token.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Overleaf Project ID and Git Token are required." })),
        )
            .into_response();
    }

    let host = custom_host
        .trim_end_matches('/')
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .to_string();
    let remote_url = format!(
        "https://git:{}@{host}/{}",
        percent_encode_component(&git_token),
        percent_encode_component(&project_id)
    );

    let result = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let tmp = tempfile::Builder::new()
            .prefix("texcellent-overleaf-")
            .tempdir()
            .map_err(|e| e.to_string())?;
        let dir = tmp.path();

        let clone = Command::new("git")
            .args(["clone", "--depth=1", &remote_url, "."])
            .current_dir(dir)
            .output()
            .map_err(|e| e.to_string())?;
        if !clone.status.success() {
            return Err(String::from_utf8_lossy(&clone.stderr).to_string());
        }

        if action == "verify" {
            let count = std::fs::read_dir(dir)
                .map(|rd| {
                    rd.flatten()
                        .filter(|e| e.file_name() != ".git")
                        .count()
                })
                .unwrap_or(0);
            return Ok(json!({
                "success": true,
                "message": format!("Connected to Overleaf project ({count} files found)."),
                "timestamp": Utc::now().to_rfc3339()
            }));
        }

        if action == "pull" {
            let tex_re = Regex::new(r"(?i)\.(?:tex|bib|sty|cls)$").unwrap();
            let mut pulled = Vec::new();
            if let Ok(rd) = std::fs::read_dir(dir) {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if tex_re.is_match(&name) {
                        if let Ok(content) = std::fs::read_to_string(entry.path()) {
                            let lang = if name.ends_with(".bib") {
                                "bibtex"
                            } else if name.ends_with(".sty") {
                                "style"
                            } else {
                                "latex"
                            };
                            pulled.push(json!({
                                "id": format!("ol-{name}-{}", Uuid::new_v4().simple()),
                                "name": name,
                                "content": content,
                                "language": lang,
                                "updatedAt": Utc::now().to_rfc3339()
                            }));
                        }
                    }
                }
            }
            return Ok(json!({
                "success": true,
                "files": pulled,
                "timestamp": Utc::now().to_rfc3339()
            }));
        }

        for f in &files {
            let target = dir.join(safe_basename(&f.name));
            std::fs::write(target, f.content.as_bytes()).map_err(|e| e.to_string())?;
        }
        let _ = Command::new("git")
            .args(["config", "user.email", "sync@texcellent.local"])
            .current_dir(dir)
            .output();
        let _ = Command::new("git")
            .args(["config", "user.name", "TeXcellent Studio"])
            .current_dir(dir)
            .output();
        let _ = Command::new("git")
            .args(["add", "-A"])
            .current_dir(dir)
            .output();
        let status_out = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(dir)
            .output()
            .map_err(|e| e.to_string())?;
        let dirty = !String::from_utf8_lossy(&status_out.stdout)
            .trim()
            .is_empty();
        if dirty {
            let _ = Command::new("git")
                .args(["commit", "-m", "Sync from TeXcellent"])
                .current_dir(dir)
                .output();
            let push = Command::new("git")
                .args(["push", "origin", "HEAD"])
                .current_dir(dir)
                .output()
                .map_err(|e| e.to_string())?;
            if !push.status.success() {
                return Err(String::from_utf8_lossy(&push.stderr).to_string());
            }
        }
        Ok(json!({
            "success": true,
            "message": if dirty {
                "Changes pushed to Overleaf Git Bridge."
            } else {
                "Overleaf repository is already up to date."
            },
            "timestamp": Utc::now().to_rfc3339()
        }))
    })
    .await;

    match result {
        Ok(Ok(val)) => Json(val).into_response(),
        Ok(Err(err)) => {
            let redact_re = Regex::new(r"https://git:[^@]+@").unwrap();
            let safe = redact_re.replace_all(&err, "https://git:***@").to_string();
            (StatusCode::BAD_GATEWAY, Json(json!({ "error": safe }))).into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn sync_easytex(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let action = body.get("action").and_then(Value::as_str).unwrap_or("test");
    let instance_url = body
        .get("instanceUrl")
        .and_then(Value::as_str)
        .unwrap_or("https://easytex.ir")
        .trim_end_matches('/');
    let project_url = body
        .get("projectUrl")
        .and_then(Value::as_str)
        .unwrap_or("");
    let api_token = body.get("apiToken").and_then(Value::as_str).unwrap_or("");
    let files: Vec<ProjectFilePayload> = body
        .get("files")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    if project_url.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "easytex.ir project URL or ID is required." })),
        )
            .into_response();
    }

    let project_id = if let Some((_, rest)) = project_url.split_once("/project/") {
        rest.split(['/', '?', '#']).next().unwrap_or(project_url)
    } else {
        project_url.trim()
    };
    let endpoint = format!(
        "{instance_url}/project/{}",
        percent_encode_component(project_id)
    );

    let mut req = if action == "push" {
        state.http_client.post(&endpoint).json(&json!({
            "projectId": project_id,
            "compiler": "xelatex",
            "files": files.iter().map(|f| json!({ "name": f.name, "content": f.content })).collect::<Vec<_>>()
        }))
    } else {
        state.http_client.get(&endpoint)
    };
    req = req.header("User-Agent", "TeXcellent-Connector/1.0");
    if !api_token.is_empty() {
        if api_token.contains('=') {
            req = req.header("Cookie", api_token);
        } else {
            req = req.header("Authorization", format!("Bearer {api_token}"));
        }
    }

    match req.send().await {
        Ok(resp) if resp.status().is_success() => Json(json!({
            "success": true,
            "projectId": project_id,
            "message": if action == "test" {
                format!("Verified connection to easytex.ir project {project_id}.")
            } else {
                format!("Synced {} file(s) with easytex.ir project {project_id}.", files.len())
            },
            "timestamp": Utc::now().to_rfc3339()
        }))
        .into_response(),
        Ok(resp) => (
            StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
            Json(json!({
                "error": format!("easytex.ir returned HTTP {}. Verify your project ID and token, or export the XePersian ZIP bundle.", resp.status().as_u16())
            })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": format!("easytex.ir unreachable: {e}. You can still export a ready-to-upload XePersian .zip archive.")
            })),
        )
            .into_response(),
    }
}

async fn serve_static(State(state): State<AppState>, uri: Uri) -> impl IntoResponse {
    let raw_path = uri.path();
    if raw_path.starts_with("/api/") {
        return (StatusCode::NOT_FOUND, "API route not found").into_response();
    }
    let Some(dist_root) = &state.dist_dir else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Frontend dist assets not found.",
        )
            .into_response();
    };

    let rel = raw_path.trim_start_matches('/');
    let mut candidate = dist_root.clone();
    if rel.is_empty() {
        candidate.push("index.html");
    } else {
        let mut safe_buf = PathBuf::new();
        for comp in Path::new(rel).components() {
            if let Component::Normal(c) = comp {
                safe_buf.push(c);
            }
        }
        candidate = dist_root.join(safe_buf);
    }

    let is_asset_path = rel.starts_with("pdfjs/")
        || rel.starts_with("assets/")
        || rel.starts_with("fonts/")
        || Path::new(rel).extension().is_some();

    let file_to_serve = if candidate.is_file() {
        candidate
    } else if is_asset_path {
        return (StatusCode::NOT_FOUND, "Static asset not found").into_response();
    } else {
        dist_root.join("index.html")
    };

    match tokio::fs::read(&file_to_serve).await {
        Ok(bytes) => {
            let ext = file_to_serve
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let mime = match ext.as_str() {
                "mjs" | "js" => "application/javascript; charset=utf-8".to_string(),
                "wasm" => "application/wasm".to_string(),
                "bcmap" => "application/octet-stream".to_string(),
                "css" => "text/css; charset=utf-8".to_string(),
                "html" => "text/html; charset=utf-8".to_string(),
                "svg" => "image/svg+xml".to_string(),
                "png" => "image/png".to_string(),
                "jpg" | "jpeg" => "image/jpeg".to_string(),
                "webp" => "image/webp".to_string(),
                "ttf" => "font/ttf".to_string(),
                "otf" => "font/otf".to_string(),
                "pfb" => "application/x-font-type1".to_string(),
                "woff" => "font/woff".to_string(),
                "woff2" => "font/woff2".to_string(),
                "json" | "webmanifest" => "application/json; charset=utf-8".to_string(),
                "ico" => "image/x-icon".to_string(),
                _ => mime_guess::from_path(&file_to_serve)
                    .first_or_octet_stream()
                    .to_string(),
            };
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime)
                .body(Body::from(bytes))
                .unwrap()
        }
        Err(_) => (StatusCode::NOT_FOUND, "Not found").into_response(),
    }
}

fn strip_data_url_prefix<'a>(raw: &'a str, fallback_mime: &'a str) -> (&'a str, &'a str) {
    if let Some(rest) = raw.strip_prefix("data:") {
        if let Some((meta, data)) = rest.split_once(',') {
            let mime = meta.split(';').next().unwrap_or(fallback_mime);
            return (mime, data);
        }
    }
    (fallback_mime, raw)
}

fn strip_code_fences(raw: &str) -> String {
    let trimmed = raw.trim();
    let re_start = Regex::new(r"(?i)^```(?:latex|tex|markdown|md|json)?\s*").unwrap();
    let without_start = re_start.replace(trimmed, "");
    without_start.trim_end().trim_end_matches("```").trim().to_string()
}
