use git2::{Oid, Repository, Sort};
use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct CommitInfo {
    pub hash: String,
    pub short_hash: String,
    pub message: String,
    pub author: String,
    pub email: String,
    pub timestamp: i64,
    pub parent_hashes: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct RefInfo {
    pub local_branches: Vec<String>,
    pub remote_branches: Vec<String>,
    pub tags: Vec<String>,
    pub is_head: bool,
}

#[derive(Clone, Debug)]
pub struct BranchEntry {
    pub name: String,
    pub commit_hash: String,
    pub is_local: bool,
}

pub struct RepoData {
    pub commits: Vec<CommitInfo>,
    pub refs: HashMap<String, RefInfo>,
    pub head_hash: Option<String>,
}

/// Collect branch entries from the refs map, sorted: local first (alphabetical), then remote (alphabetical).
pub fn collect_branches(refs: &HashMap<String, RefInfo>) -> Vec<BranchEntry> {
    let mut branches = Vec::new();
    for (hash, ref_info) in refs {
        for name in &ref_info.local_branches {
            branches.push(BranchEntry {
                name: name.clone(),
                commit_hash: hash.clone(),
                is_local: true,
            });
        }
        for name in &ref_info.remote_branches {
            branches.push(BranchEntry {
                name: name.clone(),
                commit_hash: hash.clone(),
                is_local: false,
            });
        }
    }
    branches.sort_by(|a, b| {
        b.is_local.cmp(&a.is_local).then_with(|| a.name.cmp(&b.name))
    });
    branches
}

pub fn extract(repo: &Repository) -> RepoData {
    let mut commits = Vec::new();
    let mut refs: HashMap<String, RefInfo> = HashMap::new();
    let mut head_hash: Option<String> = None;

    // Resolve HEAD
    if let Ok(head_ref) = repo.head() {
        if let Some(target) = head_ref.target() {
            head_hash = Some(target.to_string());
        }
    }

    // Collect branches
    if let Ok(branches) = repo.branches(None) {
        for branch_result in branches {
            if let Ok((branch, branch_type)) = branch_result {
                let name = branch
                    .name()
                    .ok()
                    .flatten()
                    .unwrap_or("(unknown)")
                    .to_string();
                if let Some(target) = branch.get().target().or_else(|| {
                    branch
                        .get()
                        .peel_to_commit()
                        .ok()
                        .map(|c| c.id())
                }) {
                    let hash = target.to_string();
                    let entry = refs.entry(hash.clone()).or_default();
                    match branch_type {
                        git2::BranchType::Local => entry.local_branches.push(name),
                        git2::BranchType::Remote => entry.remote_branches.push(name),
                    }
                    if let Some(ref hh) = head_hash {
                        if &hash == hh {
                            entry.is_head = true;
                        }
                    }
                }
            }
        }
    }

    // Collect tags
    if let Ok(tag_names) = repo.tag_names(None) {
        for tag_name in tag_names.iter().flatten() {
            if let Ok(reference) = repo.find_reference(&format!("refs/tags/{}", tag_name)) {
                let target = resolve_tag_target(repo, &reference);
                if let Some(oid) = target {
                    let hash = oid.to_string();
                    refs.entry(hash).or_default().tags.push(tag_name.to_string());
                }
            }
        }
    }

    // Walk commits
    if let Ok(mut revwalk) = repo.revwalk() {
        revwalk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME).ok();

        // Push all branch heads
        let mut pushed_any = false;
        if let Ok(branches) = repo.branches(None) {
            for branch_result in branches {
                if let Ok((branch, _)) = branch_result {
                    if let Some(oid) = branch.get().target() {
                        revwalk.push(oid).ok();
                        pushed_any = true;
                    }
                }
            }
        }

        // Fallback: push HEAD
        if !pushed_any {
            if let Ok(head) = repo.head() {
                if let Some(oid) = head.target() {
                    revwalk.push(oid).ok();
                }
            }
        }

        for oid_result in revwalk {
            if let Ok(oid) = oid_result {
                if let Ok(commit) = repo.find_commit(oid) {
                    let hash = oid.to_string();
                    let short_hash = hash[..7.min(hash.len())].to_string();
                    let message = commit
                        .summary()
                        .unwrap_or("")
                        .to_string();
                    let author = commit.author();
                    let parent_hashes: Vec<String> =
                        commit.parent_ids().map(|id| id.to_string()).collect();

                    commits.push(CommitInfo {
                        hash,
                        short_hash,
                        message,
                        author: author.name().unwrap_or("").to_string(),
                        email: author.email().unwrap_or("").to_string(),
                        timestamp: author.when().seconds(),
                        parent_hashes,
                    });
                }
            }
        }
    }

    // Mark HEAD ref
    if let Some(ref hh) = head_hash {
        refs.entry(hh.clone()).or_default().is_head = true;
    }

    RepoData {
        commits,
        refs,
        head_hash,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Clone, Debug)]
pub struct FileChange {
    pub old_path: String,
    pub new_path: String,
    pub status: FileStatus,
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Clone, Debug)]
pub struct CommitDetails {
    pub body: String,
    pub file_changes: Vec<FileChange>,
}

pub fn fetch_commit_details(repo_path: &Path, hash: &str) -> Option<CommitDetails> {
    let repo = Repository::open(repo_path).ok()?;
    let oid = Oid::from_str(hash).ok()?;
    let commit = repo.find_commit(oid).ok()?;

    let body = commit.body().unwrap_or("").to_string();

    let commit_tree = commit.tree().ok()?;
    let parent_tree = if commit.parent_count() > 0 {
        commit.parent(0).ok().and_then(|p| p.tree().ok())
    } else {
        None
    };

    let mut diff = repo
        .diff_tree_to_tree(parent_tree.as_ref(), Some(&commit_tree), None)
        .ok()?;

    // Enable rename detection
    diff.find_similar(None).ok();

    let mut file_changes = Vec::new();
    let num_deltas = diff.deltas().len();

    for idx in 0..num_deltas {
        let delta = diff.get_delta(idx)?;
        let status = match delta.status() {
            git2::Delta::Added => FileStatus::Added,
            git2::Delta::Deleted => FileStatus::Deleted,
            git2::Delta::Renamed => FileStatus::Renamed,
            _ => FileStatus::Modified,
        };

        let old_path = delta
            .old_file()
            .path()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let new_path = delta
            .new_file()
            .path()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();

        let (additions, deletions) =
            if let Ok(Some(patch)) = git2::Patch::from_diff(&diff, idx) {
                let (_, adds, dels) = patch.line_stats().unwrap_or((0, 0, 0));
                (adds, dels)
            } else {
                (0, 0)
            };

        file_changes.push(FileChange {
            old_path,
            new_path,
            status,
            additions,
            deletions,
        });
    }

    Some(CommitDetails {
        body,
        file_changes,
    })
}

fn resolve_tag_target(_repo: &Repository, reference: &git2::Reference) -> Option<Oid> {
    // Peel through annotated tags to find the commit
    if let Ok(obj) = reference.peel(git2::ObjectType::Commit) {
        return Some(obj.id());
    }
    reference.target()
}
