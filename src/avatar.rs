use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, SystemTime};

use git2::Repository;
use image::imageops::FilterType;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sha1::{Digest, Sha1};

use crate::git::CommitInfo;

const AVATAR_TEXTURE_SIZE: usize = 32;
const MAX_AVATAR_BYTES: u64 = 2 * 1024 * 1024;
const MAX_COMMITS_PER_AUTHOR: usize = 20;
const RECENT_COMMITS_PER_AUTHOR: usize = 8;
const REQUEST_TIMEOUT_SECS: u64 = 10;
const AVATAR_CACHE_TTL: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const MISSING_CACHE_TTL: Duration = Duration::from_secs(4 * 24 * 60 * 60);
const MISSING_MARKER_VERSION: &[u8] = b"v3\n";
const AVATAR_LOG_ENV: &str = "GIT_GRAPH_AVATAR_LOG";

#[derive(Clone, Debug, Eq, PartialEq)]
struct GitHubRemote {
    owner: String,
    repo: String,
}

/// A decoded avatar: square, straight-alpha RGBA8, already masked to a circle.
#[derive(Clone, Debug)]
pub struct AvatarImage {
    pub size: usize,
    pub rgba: Vec<u8>,
}

#[derive(Debug)]
pub struct AvatarResult {
    pub email: String,
    pub image: Option<AvatarImage>,
}

pub struct AvatarLoader {
    receiver: Option<Receiver<AvatarResult>>,
}

struct AvatarLogger {
    enabled: bool,
}

impl AvatarLogger {
    fn new() -> Self {
        Self {
            enabled: env_flag_enabled(AVATAR_LOG_ENV),
        }
    }

    fn enabled() -> Self {
        Self { enabled: true }
    }

    fn log(&self, message: impl AsRef<str>) {
        if self.enabled {
            eprintln!("[git-graph avatars] {}", message.as_ref());
        }
    }
}

struct GitHubAuth {
    token: Option<String>,
    source: Option<&'static str>,
}

impl GitHubAuth {
    fn discover() -> Self {
        for key in ["GIT_GRAPH_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"] {
            if let Some(token) = non_empty_env(key) {
                return Self {
                    token: Some(token),
                    source: Some(key),
                };
            }
        }

        if let Some(token) = gh_cli_token() {
            return Self {
                token: Some(token),
                source: Some("gh auth token"),
            };
        }

        Self {
            token: None,
            source: None,
        }
    }

    fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }
}

pub fn debug_avatar_loading(repo_path: &Path, commits: &[CommitInfo]) {
    let logger = AvatarLogger::enabled();
    let Some(remote) = find_github_remote(repo_path) else {
        logger.log("no GitHub remote found; avatar loading disabled");
        return;
    };

    let requests = collect_avatar_requests(commits);
    if requests.is_empty() {
        logger.log("no commit emails found; avatar loading disabled");
        return;
    }

    let cache = AvatarCache::new();
    let auth = GitHubAuth::discover();
    let client = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
        .user_agent("git-graph")
        .build();

    logger.log(format!(
        "debug loading avatars for {} author emails from GitHub remote {}/{}",
        requests.len(),
        remote.owner,
        remote.repo
    ));
    match auth.source {
        Some(source) => logger.log(format!("using GitHub API auth from {source}")),
        None => logger.log(
            "no GitHub API token found; private repo commit lookups may fail. Configure GH_TOKEN/GITHUB_TOKEN or `gh auth login`",
        ),
    }

    let mut resolved = 0;
    let mut missing = 0;
    for (email, commits) in requests {
        if load_or_fetch_avatar(&cache, &client, &auth, &remote, &email, &commits, &logger)
            .is_some()
        {
            resolved += 1;
        } else {
            missing += 1;
        }
    }

    logger.log(format!(
        "debug finished: {resolved} resolved, {missing} missing"
    ));
}

impl AvatarLoader {
    /// Starts resolving avatars on a background thread. `wake` is called after each
    /// result is queued so the UI can redraw and pick it up with [`AvatarLoader::drain`].
    pub fn start(
        repo_path: &Path,
        commits: &[CommitInfo],
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let logger = AvatarLogger::new();
        let remote = find_github_remote(repo_path);
        let Some(remote) = remote else {
            logger.log("no GitHub remote found; avatar loading disabled");
            return Self { receiver: None };
        };

        let requests = collect_avatar_requests(commits);
        if requests.is_empty() {
            logger.log("no commit emails found; avatar loading disabled");
            return Self { receiver: None };
        }

        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let cache = AvatarCache::new();
            let auth = GitHubAuth::discover();
            let client = ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
                .user_agent("git-graph")
                .build();

            logger.log(format!(
                "loading avatars for {} author emails from GitHub remote {}/{}",
                requests.len(),
                remote.owner,
                remote.repo
            ));
            match auth.source {
                Some(source) => logger.log(format!("using GitHub API auth from {source}")),
                None => logger.log(
                    "no GitHub API token found; private repo commit lookups may fail. Configure GH_TOKEN/GITHUB_TOKEN or `gh auth login`",
                ),
            }

            for (email, commits) in requests {
                let image = load_or_fetch_avatar(
                    &cache, &client, &auth, &remote, &email, &commits, &logger,
                );
                if sender.send(AvatarResult { email, image }).is_err() {
                    return;
                }
                wake();
            }
        });

        Self {
            receiver: Some(receiver),
        }
    }

    pub fn drain(&mut self) -> Vec<AvatarResult> {
        let mut results = Vec::new();
        if let Some(receiver) = &self.receiver {
            while let Ok(result) = receiver.try_recv() {
                results.push(result);
            }
        }
        results
    }
}

/// Avatars already in the disk cache, fresh or stale, without network access.
pub fn load_cached(commits: &[CommitInfo]) -> Vec<AvatarResult> {
    let Some(cache) = AvatarCache::new() else {
        return Vec::new();
    };
    collect_avatar_requests(commits)
        .into_iter()
        .filter_map(|(email, _)| {
            let cached = cache.cached_avatar(&email)?;
            Some(AvatarResult {
                email,
                image: Some(cached.image),
            })
        })
        .collect()
}

struct AvatarCache {
    dir: PathBuf,
}

struct CachedAvatar {
    image: AvatarImage,
    fresh: bool,
}

impl AvatarCache {
    fn new() -> Option<Self> {
        let dir = avatar_cache_dir()?;
        fs::create_dir_all(&dir).ok()?;
        Some(Self { dir })
    }

    fn cached_avatar(&self, email: &str) -> Option<CachedAvatar> {
        let path = self.avatar_path(email);
        let bytes = fs::read(&path).ok()?;
        let image = decode_avatar_image(&bytes)?;
        let fresh = file_is_fresh(&path, AVATAR_CACHE_TTL);
        Some(CachedAvatar { image, fresh })
    }

    fn has_fresh_missing_marker(&self, email: &str) -> bool {
        let path = self.missing_path(email);
        fs::read(&path).ok().as_deref() == Some(MISSING_MARKER_VERSION)
            && file_is_fresh(&path, MISSING_CACHE_TTL)
    }

    fn store_avatar(&self, email: &str, bytes: &[u8]) {
        let _ = fs::write(self.avatar_path(email), bytes);
        let _ = fs::remove_file(self.missing_path(email));
    }

    fn store_missing_marker(&self, email: &str) {
        let _ = fs::write(self.missing_path(email), MISSING_MARKER_VERSION);
    }

    fn avatar_path(&self, email: &str) -> PathBuf {
        self.dir.join(format!("{}.img", cache_key_for_email(email)))
    }

    fn missing_path(&self, email: &str) -> PathBuf {
        self.dir
            .join(format!("{}.miss", cache_key_for_email(email)))
    }
}

fn avatar_cache_dir() -> Option<PathBuf> {
    let base = env::var_os("XDG_CACHE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;

    Some(base.join("git-graph").join("avatars"))
}

fn env_flag_enabled(name: &str) -> bool {
    env::var(name).ok().is_some_and(|value| {
        let value = value.trim();
        !value.is_empty() && value != "0" && !value.eq_ignore_ascii_case("false")
    })
}

fn non_empty_env(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn gh_cli_token() -> Option<String> {
    let output = Command::new("gh").args(["auth", "token"]).output().ok()?;
    if !output.status.success() {
        return None;
    }

    String::from_utf8(output.stdout)
        .ok()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

fn cache_key_for_email(email: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(email.trim().to_lowercase().as_bytes());
    format!("{:x}", hasher.finalize())
}

fn file_is_fresh(path: &Path, ttl: Duration) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    let Ok(age) = SystemTime::now().duration_since(modified) else {
        return false;
    };
    age <= ttl
}

fn find_github_remote(repo_path: &Path) -> Option<GitHubRemote> {
    let repo = Repository::discover(repo_path).ok()?;
    let remotes = repo.remotes().ok()?;
    let mut first_match = None;

    for remote_name in remotes.iter().flatten() {
        let Ok(remote) = repo.find_remote(remote_name) else {
            continue;
        };
        let Some(remote_url) = remote.url() else {
            continue;
        };
        let Some(github_remote) = parse_github_remote_url(remote_url) else {
            continue;
        };

        if remote_name == "origin" {
            return Some(github_remote);
        }

        if first_match.is_none() {
            first_match = Some(github_remote);
        }
    }

    first_match
}

fn collect_avatar_requests(commits: &[CommitInfo]) -> Vec<(String, Vec<String>)> {
    let mut grouped: HashMap<String, Vec<String>> = HashMap::new();
    for commit in commits {
        if commit.email.is_empty() {
            continue;
        }

        grouped
            .entry(commit.email.clone())
            .or_default()
            .push(commit.hash.clone());
    }

    let mut requests: Vec<(String, Vec<String>)> = grouped
        .into_iter()
        .map(|(email, hashes)| (email, sample_commit_hashes(&hashes)))
        .collect();
    requests.sort_by(|a, b| a.0.cmp(&b.0));
    requests
}

fn sample_commit_hashes(hashes: &[String]) -> Vec<String> {
    if hashes.len() <= MAX_COMMITS_PER_AUTHOR {
        return hashes.to_vec();
    }

    let recent_count = RECENT_COMMITS_PER_AUTHOR.min(hashes.len());
    let mut indexes: Vec<usize> = (0..recent_count).collect();
    let last = hashes.len() - 1;
    let spread_slots = MAX_COMMITS_PER_AUTHOR.saturating_sub(indexes.len());

    for slot in 1..=spread_slots {
        let idx = slot * last / spread_slots;
        push_unique_index(&mut indexes, idx);
    }

    if let Some(last_pos) = indexes.iter().position(|idx| *idx == last) {
        indexes.remove(last_pos);
    }

    for idx in recent_count..last {
        if indexes.len() >= MAX_COMMITS_PER_AUTHOR - 1 {
            break;
        }
        push_unique_index(&mut indexes, idx);
    }

    indexes.push(last);
    indexes
        .into_iter()
        .take(MAX_COMMITS_PER_AUTHOR)
        .map(|idx| hashes[idx].clone())
        .collect()
}

fn push_unique_index(indexes: &mut Vec<usize>, idx: usize) {
    if !indexes.contains(&idx) {
        indexes.push(idx);
    }
}

fn load_or_fetch_avatar(
    cache: &Option<AvatarCache>,
    client: &ureq::Agent,
    auth: &GitHubAuth,
    remote: &GitHubRemote,
    email: &str,
    commits: &[String],
    logger: &AvatarLogger,
) -> Option<AvatarImage> {
    let cached_avatar = cache.as_ref().and_then(|cache| cache.cached_avatar(email));
    if let Some(cached_avatar) = &cached_avatar {
        if cached_avatar.fresh {
            logger.log(format!("{email}: cache hit"));
            return Some(cached_avatar.image.clone());
        }
        logger.log(format!("{email}: stale cache entry; refreshing"));
    }

    if let Some(username) = parse_github_noreply_username(email) {
        if let Some(bytes) = fetch_public_github_avatar_bytes(client, username) {
            let Some(image) = decode_avatar_image(&bytes) else {
                logger.log(format!(
                    "{email}: downloaded noreply avatar but image decode failed"
                ));
                return cached_avatar.map(|cached| cached.image);
            };
            if let Some(cache) = cache {
                cache.store_avatar(email, &bytes);
            }
            logger.log(format!(
                "{email}: resolved via GitHub noreply username {username}"
            ));
            return Some(image);
        }
        logger.log(format!(
            "{email}: GitHub noreply username {username} did not return an avatar"
        ));
    }

    if cache
        .as_ref()
        .is_some_and(|cache| cache.has_fresh_missing_marker(email))
    {
        logger.log(format!("{email}: fresh missing marker; skipping lookup"));
        return None;
    }

    let commit_fetch = fetch_avatar_bytes_for_author(client, auth, remote, email, commits, logger);
    let fetched_avatar = match commit_fetch {
        AvatarFetch::Found(bytes) => AvatarFetch::Found(bytes),
        AvatarFetch::NotFound => {
            fetch_public_github_avatar_bytes_for_email(client, auth, email, logger)
        }
        AvatarFetch::Error => {
            match fetch_public_github_avatar_bytes_for_email(client, auth, email, logger) {
                AvatarFetch::Found(bytes) => AvatarFetch::Found(bytes),
                AvatarFetch::NotFound | AvatarFetch::Error => AvatarFetch::Error,
            }
        }
    };

    match fetched_avatar {
        AvatarFetch::Found(bytes) => {
            let Some(image) = decode_avatar_image(&bytes) else {
                logger.log(format!(
                    "{email}: downloaded avatar but image decode failed"
                ));
                return cached_avatar.map(|cached| cached.image);
            };
            if let Some(cache) = cache {
                cache.store_avatar(email, &bytes);
            }
            logger.log(format!("{email}: avatar resolved and cached"));
            Some(image)
        }
        AvatarFetch::NotFound => {
            if cached_avatar.is_none()
                && let Some(cache) = cache
            {
                cache.store_missing_marker(email);
            }

            logger.log(format!("{email}: avatar not found; stored missing marker"));
            cached_avatar.map(|cached_avatar| cached_avatar.image)
        }
        AvatarFetch::Error => {
            logger.log(format!(
                "{email}: avatar lookup failed; not storing missing marker"
            ));
            cached_avatar.map(|cached_avatar| cached_avatar.image)
        }
    }
}

fn fetch_public_github_avatar_bytes_for_email(
    client: &ureq::Agent,
    auth: &GitHubAuth,
    email: &str,
    logger: &AvatarLogger,
) -> AvatarFetch {
    let url = format!(
        "https://api.github.com/search/users?q={}+in:email&per_page=1",
        encode_query_value(email.trim())
    );
    let search = match github_api_json::<GitHubUserSearchResponse>(client, auth, &url) {
        Ok(search) => search,
        Err(error) => {
            logger.log(format!("{email}: GitHub user search failed: {error}"));
            return AvatarFetch::Error;
        }
    };
    let Some(avatar_url) = search
        .items
        .into_iter()
        .next()
        .and_then(|item| item.avatar_url)
    else {
        logger.log(format!(
            "{email}: GitHub user search found no public email match"
        ));
        return AvatarFetch::NotFound;
    };
    match download_avatar_bytes(client, &sized_avatar_url(&avatar_url)) {
        Some(bytes) => {
            logger.log(format!("{email}: resolved via GitHub public email search"));
            AvatarFetch::Found(bytes)
        }
        None => {
            logger.log(format!(
                "{email}: GitHub public email avatar download failed"
            ));
            AvatarFetch::Error
        }
    }
}

fn encode_query_value(value: &str) -> String {
    utf8_percent_encode(value, NON_ALPHANUMERIC).to_string()
}

fn github_api_get(
    client: &ureq::Agent,
    auth: &GitHubAuth,
    url: &str,
) -> Result<ureq::Response, GitHubApiError> {
    let request = client
        .get(url)
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28");

    let result = if let Some(token) = auth.token() {
        let authorization = format!("Bearer {token}");
        request.set("Authorization", &authorization).call()
    } else {
        request.call()
    };
    result.map_err(|error| GitHubApiError::from_ureq(&error))
}

fn github_api_json<T: DeserializeOwned>(
    client: &ureq::Agent,
    auth: &GitHubAuth,
    url: &str,
) -> Result<T, GitHubApiError> {
    match github_api_get(client, auth, url) {
        Ok(response) => response
            .into_json::<T>()
            .map_err(|error| GitHubApiError::InvalidJson(error.to_string())),
        Err(ureq_error) => match gh_api_json::<T>(url) {
            Ok(value) => Ok(value),
            Err(gh_error) => {
                if auth.token().is_none() {
                    Err(gh_error)
                } else {
                    Err(ureq_error)
                }
            }
        },
    }
}

fn gh_api_json<T: DeserializeOwned>(url: &str) -> Result<T, GitHubApiError> {
    let output = Command::new("gh")
        .args(["api", url])
        .output()
        .map_err(|error| GitHubApiError::Other(format!("gh api could not be started: {error}")))?;

    if !output.status.success() {
        return Err(GitHubApiError::from_gh_output(&output));
    }

    serde_json::from_slice::<T>(&output.stdout).map_err(|error| {
        GitHubApiError::InvalidJson(format!("gh api returned invalid JSON: {error}"))
    })
}

enum GitHubApiError {
    NotFound,
    Http(u16),
    InvalidJson(String),
    Other(String),
}

impl GitHubApiError {
    fn from_ureq(error: &ureq::Error) -> Self {
        match error {
            ureq::Error::Status(422, _) => Self::NotFound,
            ureq::Error::Status(status, _) => Self::Http(*status),
            error => Self::Other(error.to_string()),
        }
    }

    fn from_gh_output(output: &std::process::Output) -> Self {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let combined = format!("{stdout}{stderr}");

        if combined.contains("HTTP 422") || combined.contains("\"status\":\"422\"") {
            Self::NotFound
        } else if let Some(status) = parse_http_status(&combined) {
            Self::Http(status)
        } else {
            Self::Other(combined.trim().to_string())
        }
    }
}

impl std::fmt::Display for GitHubApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(formatter, "not found on GitHub"),
            Self::Http(status) => write!(formatter, "GitHub API HTTP {status}"),
            Self::InvalidJson(error) | Self::Other(error) => formatter.write_str(error),
        }
    }
}

fn parse_http_status(message: &str) -> Option<u16> {
    let (_, after_http) = message.split_once("HTTP ")?;
    after_http
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()
}

enum AvatarFetch {
    Found(Vec<u8>),
    NotFound,
    Error,
}

fn fetch_avatar_bytes_for_author(
    client: &ureq::Agent,
    auth: &GitHubAuth,
    remote: &GitHubRemote,
    email: &str,
    commits: &[String],
    logger: &AvatarLogger,
) -> AvatarFetch {
    let mut saw_error = false;

    for commit_hash in commits {
        match fetch_github_avatar_url(client, auth, remote, commit_hash, email, logger) {
            AvatarUrlFetch::Found(avatar_url) => {
                match download_avatar_bytes(client, &sized_avatar_url(&avatar_url)) {
                    Some(bytes) => return AvatarFetch::Found(bytes),
                    None => {
                        logger.log(format!(
                            "{email}: avatar download from commit {} failed",
                            short_hash(commit_hash)
                        ));
                        saw_error = true;
                    }
                }
            }
            AvatarUrlFetch::NotFound => {}
            AvatarUrlFetch::Error => saw_error = true,
        }
    }

    if saw_error {
        AvatarFetch::Error
    } else {
        AvatarFetch::NotFound
    }
}

enum AvatarUrlFetch {
    Found(String),
    NotFound,
    Error,
}

fn fetch_github_avatar_url(
    client: &ureq::Agent,
    auth: &GitHubAuth,
    remote: &GitHubRemote,
    commit_hash: &str,
    email: &str,
    logger: &AvatarLogger,
) -> AvatarUrlFetch {
    let url = format!(
        "https://api.github.com/repos/{}/{}/commits/{}",
        remote.owner, remote.repo, commit_hash
    );
    let commit = match github_api_json::<GitHubCommitResponse>(client, auth, &url) {
        Ok(commit) => commit,
        Err(GitHubApiError::NotFound) => {
            logger.log(format!(
                "{email}: commit {} was not found on GitHub",
                short_hash(commit_hash)
            ));
            return AvatarUrlFetch::NotFound;
        }
        Err(error) => {
            logger.log(format!(
                "{email}: commit {} lookup failed: {error}",
                short_hash(commit_hash)
            ));
            return AvatarUrlFetch::Error;
        }
    };

    match commit.author.and_then(|author| author.avatar_url) {
        Some(avatar_url) => {
            logger.log(format!(
                "{email}: resolved via GitHub commit {}",
                short_hash(commit_hash)
            ));
            AvatarUrlFetch::Found(avatar_url)
        }
        None => {
            logger.log(format!(
                "{email}: commit {} has no linked GitHub author",
                short_hash(commit_hash)
            ));
            AvatarUrlFetch::NotFound
        }
    }
}

fn download_avatar_bytes(client: &ureq::Agent, url: &str) -> Option<Vec<u8>> {
    let response = client.get(url).call().ok()?;
    let mut bytes = Vec::new();
    let mut reader = response.into_reader().take(MAX_AVATAR_BYTES + 1);
    reader.read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_AVATAR_BYTES {
        return None;
    }
    Some(bytes)
}

fn fetch_public_github_avatar_bytes(client: &ureq::Agent, username: &str) -> Option<Vec<u8>> {
    let username = encode_path_segment(username);
    let url = format!("https://github.com/{username}.png?size=64");
    download_avatar_bytes(client, &url)
}

fn decode_avatar_image(bytes: &[u8]) -> Option<AvatarImage> {
    let image = image::load_from_memory(bytes).ok()?;
    let mut rgba = image
        .resize_to_fill(
            AVATAR_TEXTURE_SIZE as u32,
            AVATAR_TEXTURE_SIZE as u32,
            FilterType::Lanczos3,
        )
        .to_rgba8()
        .into_raw();

    apply_circle_alpha_mask(&mut rgba, AVATAR_TEXTURE_SIZE);
    Some(AvatarImage {
        size: AVATAR_TEXTURE_SIZE,
        rgba,
    })
}

fn apply_circle_alpha_mask(rgba: &mut [u8], size: usize) {
    let center = (size as f32 - 1.0) / 2.0;
    let radius = size as f32 / 2.0;

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let distance = (dx * dx + dy * dy).sqrt();
            let alpha_scale = (radius - distance).clamp(0.0, 1.0);
            let alpha_idx = (y * size + x) * 4 + 3;
            rgba[alpha_idx] = (rgba[alpha_idx] as f32 * alpha_scale) as u8;
        }
    }
}

fn sized_avatar_url(url: &str) -> String {
    if url.contains('?') {
        format!("{url}&s=64")
    } else {
        format!("{url}?s=64")
    }
}

fn encode_path_segment(value: &str) -> String {
    utf8_percent_encode(value, NON_ALPHANUMERIC).to_string()
}

fn short_hash(hash: &str) -> &str {
    &hash[..7.min(hash.len())]
}

fn parse_github_noreply_username(email: &str) -> Option<&str> {
    let local = email.trim().strip_suffix("@users.noreply.github.com")?;
    let username = local
        .rsplit_once('+')
        .map_or(local, |(_, username)| username);
    if username.is_empty() || !username.chars().all(is_valid_github_username_char) {
        return None;
    }
    Some(username)
}

fn is_valid_github_username_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '[' | ']')
}

fn parse_github_remote_url(url: &str) -> Option<GitHubRemote> {
    let path = [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|prefix| url.strip_prefix(prefix))?;

    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut parts = path.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        return None;
    }

    Some(GitHubRemote {
        owner: owner.to_string(),
        repo: repo.to_string(),
    })
}

#[derive(Deserialize)]
struct GitHubCommitResponse {
    author: Option<GitHubCommitAuthor>,
}

#[derive(Deserialize)]
struct GitHubCommitAuthor {
    avatar_url: Option<String>,
}

#[derive(Deserialize)]
struct GitHubUserSearchResponse {
    items: Vec<GitHubUserSearchItem>,
}

#[derive(Deserialize)]
struct GitHubUserSearchItem {
    avatar_url: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{
        GitHubRemote, cache_key_for_email, encode_path_segment, encode_query_value,
        parse_github_noreply_username, parse_github_remote_url, sample_commit_hashes,
    };

    #[test]
    fn parses_https_remote_with_git_suffix() {
        assert_eq!(
            parse_github_remote_url("https://github.com/owner/repo.git"),
            Some(GitHubRemote {
                owner: "owner".to_string(),
                repo: "repo".to_string(),
            })
        );
    }

    #[test]
    fn parses_https_remote_without_git_suffix() {
        assert_eq!(
            parse_github_remote_url("https://github.com/owner/repo"),
            Some(GitHubRemote {
                owner: "owner".to_string(),
                repo: "repo".to_string(),
            })
        );
    }

    #[test]
    fn parses_ssh_remote() {
        assert_eq!(
            parse_github_remote_url("git@github.com:owner/repo.git"),
            Some(GitHubRemote {
                owner: "owner".to_string(),
                repo: "repo".to_string(),
            })
        );
    }

    #[test]
    fn ignores_non_github_remote() {
        assert_eq!(
            parse_github_remote_url("https://gitlab.com/owner/repo.git"),
            None
        );
    }

    #[test]
    fn cache_key_normalizes_email_without_leaking_it() {
        let key = cache_key_for_email(" Alice@Example.com ");

        assert_eq!(key, cache_key_for_email("alice@example.com"));
        assert!(!key.contains("alice"));
        assert!(!key.contains("example"));
    }

    #[test]
    fn encodes_email_for_github_user_search_query() {
        assert_eq!(
            encode_query_value("alice+work@example.com"),
            "alice%2Bwork%40example%2Ecom"
        );
    }

    #[test]
    fn encodes_github_bot_login_for_avatar_url_path() {
        assert_eq!(
            encode_path_segment("dependabot[bot]"),
            "dependabot%5Bbot%5D"
        );
    }

    #[test]
    fn samples_recent_commits_before_spread_commits() {
        let hashes: Vec<String> = (0..40).map(|idx| format!("commit-{idx}")).collect();
        let sampled = sample_commit_hashes(&hashes);

        assert_eq!(sampled.len(), 20);
        assert!(sampled.starts_with(&[
            "commit-0".to_string(),
            "commit-1".to_string(),
            "commit-2".to_string(),
            "commit-3".to_string(),
            "commit-4".to_string(),
            "commit-5".to_string(),
            "commit-6".to_string(),
            "commit-7".to_string(),
        ]));
        assert_eq!(sampled.last().map(String::as_str), Some("commit-39"));
    }

    #[test]
    fn parses_github_noreply_username_formats() {
        assert_eq!(
            parse_github_noreply_username("12345+octocat@users.noreply.github.com"),
            Some("octocat")
        );
        assert_eq!(
            parse_github_noreply_username("octocat@users.noreply.github.com"),
            Some("octocat")
        );
        assert_eq!(
            parse_github_noreply_username("49699333+dependabot[bot]@users.noreply.github.com"),
            Some("dependabot[bot]")
        );
    }

    #[test]
    fn ignores_non_github_noreply_email_for_profile_fallback() {
        assert_eq!(parse_github_noreply_username("alice@example.com"), None);
        assert_eq!(
            parse_github_noreply_username("bad/name@users.noreply.github.com"),
            None
        );
    }
}
