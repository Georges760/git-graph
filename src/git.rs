use git2::{Oid, Repository, Sort};
use std::collections::HashMap;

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

pub struct RepoData {
    pub commits: Vec<CommitInfo>,
    pub refs: HashMap<String, RefInfo>,
    pub head_hash: Option<String>,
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

fn resolve_tag_target(_repo: &Repository, reference: &git2::Reference) -> Option<Oid> {
    // Peel through annotated tags to find the commit
    if let Ok(obj) = reference.peel(git2::ObjectType::Commit) {
        return Some(obj.id());
    }
    reference.target()
}
