use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, SystemTime};

use eframe::egui::ColorImage;
use git2::Repository;
use image::imageops::FilterType;
use serde::Deserialize;
use sha1::{Digest, Sha1};

use crate::git::CommitInfo;

const AVATAR_TEXTURE_SIZE: usize = 32;
const MAX_AVATAR_BYTES: u64 = 2 * 1024 * 1024;
const MAX_COMMITS_PER_AUTHOR: usize = 5;
const REQUEST_TIMEOUT_SECS: u64 = 10;
const AVATAR_CACHE_TTL: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const MISSING_CACHE_TTL: Duration = Duration::from_secs(4 * 24 * 60 * 60);

#[derive(Clone, Debug, Eq, PartialEq)]
struct GitHubRemote {
    owner: String,
    repo: String,
}

#[derive(Debug)]
pub struct AvatarResult {
    pub email: String,
    pub image: Option<ColorImage>,
}

pub struct AvatarLoader {
    receiver: Option<Receiver<AvatarResult>>,
}

impl AvatarLoader {
    pub fn start(repo_path: &Path, commits: &[CommitInfo]) -> Self {
        let remote = find_github_remote(repo_path);
        let Some(remote) = remote else {
            return Self { receiver: None };
        };

        let requests = collect_avatar_requests(commits);
        if requests.is_empty() {
            return Self { receiver: None };
        }

        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let cache = AvatarCache::new();
            let client = ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
                .user_agent("git-graph")
                .build();

            for (email, commits) in requests {
                let image = load_or_fetch_avatar(&cache, &client, &remote, &email, &commits);
                if sender.send(AvatarResult { email, image }).is_err() {
                    return;
                }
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

struct AvatarCache {
    dir: PathBuf,
}

struct CachedAvatar {
    image: ColorImage,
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
        file_is_fresh(&self.missing_path(email), MISSING_CACHE_TTL)
    }

    fn store_avatar(&self, email: &str, bytes: &[u8]) {
        let _ = fs::write(self.avatar_path(email), bytes);
        let _ = fs::remove_file(self.missing_path(email));
    }

    fn store_missing_marker(&self, email: &str) {
        let _ = fs::write(self.missing_path(email), b"");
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

    let last = hashes.len() - 1;
    [0, last / 4, last / 2, (last * 3) / 4, last]
        .into_iter()
        .map(|idx| hashes[idx].clone())
        .collect()
}

fn load_or_fetch_avatar(
    cache: &Option<AvatarCache>,
    client: &ureq::Agent,
    remote: &GitHubRemote,
    email: &str,
    commits: &[String],
) -> Option<ColorImage> {
    let cached_avatar = cache.as_ref().and_then(|cache| cache.cached_avatar(email));
    if let Some(cached_avatar) = &cached_avatar {
        if cached_avatar.fresh {
            return Some(cached_avatar.image.clone());
        }
    }

    if cache
        .as_ref()
        .is_some_and(|cache| cache.has_fresh_missing_marker(email))
    {
        return None;
    }

    match fetch_avatar_bytes_for_author(client, remote, commits) {
        AvatarFetch::Found(bytes) => {
            let Some(image) = decode_avatar_image(&bytes) else {
                return cached_avatar.map(|cached| cached.image);
            };
            if let Some(cache) = cache {
                cache.store_avatar(email, &bytes);
            }
            Some(image)
        }
        AvatarFetch::NotFound => {
            if let Some(cached_avatar) = cached_avatar {
                return Some(cached_avatar.image);
            }
            if let Some(cache) = cache {
                cache.store_missing_marker(email);
            }
            None
        }
        AvatarFetch::Error => cached_avatar.map(|cached| cached.image),
    }
}

enum AvatarFetch {
    Found(Vec<u8>),
    NotFound,
    Error,
}

fn fetch_avatar_bytes_for_author(
    client: &ureq::Agent,
    remote: &GitHubRemote,
    commits: &[String],
) -> AvatarFetch {
    let mut saw_error = false;

    for commit_hash in commits {
        match fetch_github_avatar_url(client, remote, commit_hash) {
            AvatarUrlFetch::Found(avatar_url) => {
                match download_avatar_bytes(client, &sized_avatar_url(&avatar_url)) {
                    Some(bytes) => return AvatarFetch::Found(bytes),
                    None => saw_error = true,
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
    remote: &GitHubRemote,
    commit_hash: &str,
) -> AvatarUrlFetch {
    let url = format!(
        "https://api.github.com/repos/{}/{}/commits/{}",
        remote.owner, remote.repo, commit_hash
    );
    let response = match client.get(&url).call() {
        Ok(response) => response,
        Err(ureq::Error::Status(404 | 422, _)) => return AvatarUrlFetch::NotFound,
        Err(_) => return AvatarUrlFetch::Error,
    };

    let Ok(commit) = response.into_json::<GitHubCommitResponse>() else {
        return AvatarUrlFetch::Error;
    };

    match commit.author.and_then(|author| author.avatar_url) {
        Some(avatar_url) => AvatarUrlFetch::Found(avatar_url),
        None => AvatarUrlFetch::NotFound,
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

fn decode_avatar_image(bytes: &[u8]) -> Option<ColorImage> {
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
    Some(ColorImage::from_rgba_unmultiplied(
        [AVATAR_TEXTURE_SIZE, AVATAR_TEXTURE_SIZE],
        &rgba,
    ))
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

fn parse_github_remote_url(url: &str) -> Option<GitHubRemote> {
    let path = if let Some(path) = url.strip_prefix("https://github.com/") {
        path
    } else if let Some(path) = url.strip_prefix("git@github.com:") {
        path
    } else if let Some(path) = url.strip_prefix("ssh://git@github.com/") {
        path
    } else {
        return None;
    };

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

#[cfg(test)]
mod tests {
    use super::{cache_key_for_email, parse_github_remote_url, GitHubRemote};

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
}
