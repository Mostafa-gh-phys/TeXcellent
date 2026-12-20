use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_COMPILED_CACHE: usize = 25;
const CACHE_TTL: Duration = Duration::from_secs(30 * 60);

#[derive(Clone)]
pub struct CachedPdf {
    pub buffer: Vec<u8>,
    pub filename: String,
    pub created_at: Instant,
}

#[derive(Clone)]
pub struct CachedArtifactFile {
    pub buffer: Vec<u8>,
    pub mime_type: String,
}

#[derive(Clone)]
pub struct CachedArtifactBag {
    pub job_base: String,
    pub files: HashMap<String, CachedArtifactFile>,
    pub order: Vec<String>,
    pub created_at: Instant,
}

#[derive(Clone)]
pub struct OAuthSession {
    pub access_token: String,
    pub username: String,
}

#[derive(Default)]
struct CacheInner {
    pdfs: HashMap<String, CachedPdf>,
    pdf_order: Vec<String>,
    artifacts: HashMap<String, CachedArtifactBag>,
    artifact_order: Vec<String>,
    oauth_sessions: HashMap<String, OAuthSession>,
}

#[derive(Clone)]
pub struct AppState {
    inner: Arc<Mutex<CacheInner>>,
    pub dist_dir: Option<std::path::PathBuf>,
    pub http_client: reqwest::Client,
}

impl AppState {
    pub fn new(dist_dir: Option<std::path::PathBuf>) -> Self {
        let http_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(45))
            .user_agent("TeXcellent-Tauri/1.0")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            inner: Arc::new(Mutex::new(CacheInner::default())),
            dist_dir,
            http_client,
        }
    }

    pub fn store_pdf(&self, compile_id: String, filename: String, buffer: Vec<u8>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.pdf_order.retain(|k| k != &compile_id);
            guard.pdf_order.push(compile_id.clone());
            guard.pdfs.insert(
                compile_id,
                CachedPdf {
                    buffer,
                    filename,
                    created_at: Instant::now(),
                },
            );
            prune_locked(&mut guard);
        }
    }

    pub fn get_pdf(&self, compile_id: &str) -> Option<CachedPdf> {
        self.inner.lock().ok()?.pdfs.get(compile_id).cloned()
    }

    pub fn replace_pdf_and_artifact(&self, compile_id: &str, buffer: Vec<u8>) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        let filename = match guard.pdfs.get_mut(compile_id) {
            Some(entry) => {
                entry.buffer = buffer.clone();
                entry.created_at = Instant::now();
                entry.filename.clone()
            }
            None => return false,
        };
        if let Some(bag) = guard.artifacts.get_mut(compile_id) {
            bag.created_at = Instant::now();
            if let Some(file_entry) = bag.files.get_mut(&filename) {
                file_entry.buffer = buffer;
            } else {
                bag.order.push(filename.clone());
                bag.files.insert(
                    filename,
                    CachedArtifactFile {
                        buffer,
                        mime_type: "application/pdf".to_string(),
                    },
                );
            }
        }
        true
    }

    pub fn store_artifacts(
        &self,
        compile_id: String,
        job_base: String,
        entries: Vec<(String, Vec<u8>, String)>,
    ) {
        if let Ok(mut guard) = self.inner.lock() {
            let mut files = HashMap::new();
            let mut order = Vec::new();
            for (name, buffer, mime_type) in entries {
                if name.is_empty() || files.contains_key(&name) {
                    continue;
                }
                order.push(name.clone());
                files.insert(name, CachedArtifactFile { buffer, mime_type });
            }
            guard.artifact_order.retain(|k| k != &compile_id);
            guard.artifact_order.push(compile_id.clone());
            guard.artifacts.insert(
                compile_id,
                CachedArtifactBag {
                    job_base,
                    files,
                    order,
                    created_at: Instant::now(),
                },
            );
            prune_locked(&mut guard);
        }
    }

    pub fn get_artifact(&self, compile_id: &str, name: &str) -> Option<CachedArtifactFile> {
        self.inner
            .lock()
            .ok()?
            .artifacts
            .get(compile_id)?
            .files
            .get(name)
            .cloned()
    }

    pub fn get_artifact_bag(&self, compile_id: &str) -> Option<CachedArtifactBag> {
        self.inner.lock().ok()?.artifacts.get(compile_id).cloned()
    }

    pub fn store_oauth_session(&self, session_key: String, access_token: String, username: String) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.oauth_sessions.insert(
                session_key,
                OAuthSession {
                    access_token,
                    username,
                },
            );
        }
    }

    pub fn resolve_github_token(&self, token: Option<&str>, session_key: Option<&str>) -> Option<String> {
        if let Some(t) = token.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(t.to_string());
        }
        if let Some(key) = session_key.map(str::trim).filter(|s| !s.is_empty()) {
            return self
                .inner
                .lock()
                .ok()?
                .oauth_sessions
                .get(key)
                .map(|s| s.access_token.clone());
        }
        None
    }
}

fn prune_locked(inner: &mut CacheInner) {
    let now = Instant::now();
    inner.pdfs.retain(|_, v| now.duration_since(v.created_at) < CACHE_TTL);
    inner.pdf_order.retain(|k| inner.pdfs.contains_key(k));
    while inner.pdf_order.len() > MAX_COMPILED_CACHE {
        let oldest = inner.pdf_order.remove(0);
        inner.pdfs.remove(&oldest);
    }

    inner
        .artifacts
        .retain(|_, v| now.duration_since(v.created_at) < CACHE_TTL);
    inner.artifact_order.retain(|k| inner.artifacts.contains_key(k));
    while inner.artifact_order.len() > MAX_COMPILED_CACHE {
        let oldest = inner.artifact_order.remove(0);
        inner.artifacts.remove(&oldest);
    }
}
