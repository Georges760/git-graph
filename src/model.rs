//! UI-independent application state, shared by the GUI and the TUI.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::git::{self, BranchEntry, CommitDetails, CommitInfo, RefInfo, RepoData};
use crate::graph::Graph;

pub struct Model {
    all_commits: Vec<CommitInfo>,
    /// commits shown with the current filter, in display order
    pub commits: Vec<CommitInfo>,
    pub refs: HashMap<String, RefInfo>,
    pub head_hash: Option<String>,
    /// layout of `commits`; rows index `commits`
    pub graph: Rc<Graph>,
    /// row of HEAD in `commits`
    pub head_index: Option<usize>,
    pub all_branches: Vec<BranchEntry>,
    pub show_remote_branches: bool,
    /// `None` shows every branch
    pub selected_branch: Option<String>,
    /// row whose details are expanded
    pub expanded: Option<usize>,
    repo_path: PathBuf,
    details_cache: HashMap<String, CommitDetails>,
}

impl Model {
    pub fn new(data: RepoData, repo_path: PathBuf) -> Self {
        let all_branches = git::collect_branches(&data.refs);
        let mut model = Model {
            commits: Vec::new(),
            all_commits: data.commits,
            refs: data.refs,
            head_hash: data.head_hash,
            graph: Rc::new(Graph::build(&[])),
            head_index: None,
            all_branches,
            show_remote_branches: true,
            selected_branch: None,
            expanded: None,
            repo_path,
            details_cache: HashMap::new(),
        };
        model.apply_filter();
        model
    }

    pub fn repo_path(&self) -> &Path {
        &self.repo_path
    }

    pub fn all_commits(&self) -> &[CommitInfo] {
        &self.all_commits
    }

    /// branches offered by the branch filter
    pub fn visible_branches(&self) -> impl Iterator<Item = &BranchEntry> {
        self.all_branches
            .iter()
            .filter(|branch| branch.is_local || self.show_remote_branches)
    }

    pub fn set_show_remote_branches(&mut self, show: bool) {
        if show == self.show_remote_branches {
            return;
        }
        self.show_remote_branches = show;
        // hiding remotes while one is selected falls back to every branch
        if !show
            && let Some(selected) = &self.selected_branch
            && self
                .all_branches
                .iter()
                .any(|branch| &branch.name == selected && !branch.is_local)
        {
            self.selected_branch = None;
        }
        self.apply_filter();
    }

    pub fn set_selected_branch(&mut self, branch: Option<String>) {
        if branch != self.selected_branch {
            self.selected_branch = branch;
            self.apply_filter();
        }
    }

    /// expands `row`, or collapses it if it is already expanded
    pub fn toggle_expanded(&mut self, row: usize) {
        if self.expanded == Some(row) {
            self.expanded = None;
            return;
        }
        let Some(commit) = self.commits.get(row) else {
            return;
        };
        if !self.details_cache.contains_key(&commit.hash)
            && let Some(details) = git::fetch_commit_details(&self.repo_path, &commit.hash)
        {
            self.details_cache.insert(commit.hash.clone(), details);
        }
        self.expanded = Some(row);
    }

    /// details of `row`, if they have been loaded
    pub fn details(&self, row: usize) -> Option<&CommitDetails> {
        self.details_cache.get(&self.commits.get(row)?.hash)
    }

    pub fn is_head(&self, row: usize) -> bool {
        self.head_index == Some(row)
    }

    /// Filters commits by the selected branch and remote visibility, then rebuilds the graph.
    fn apply_filter(&mut self) {
        self.commits = match &self.selected_branch {
            None if self.show_remote_branches => self.all_commits.clone(),
            // every local branch
            None => self.reachable_from(
                self.all_branches
                    .iter()
                    .filter(|branch| branch.is_local)
                    .map(|branch| branch.commit_hash.as_str()),
            ),
            Some(name) => match self.all_branches.iter().find(|branch| &branch.name == name) {
                Some(branch) => self.reachable_from(std::iter::once(branch.commit_hash.as_str())),
                None => self.all_commits.clone(),
            },
        };
        self.graph = Rc::new(Graph::build(&self.commits));
        self.head_index = self
            .head_hash
            .as_ref()
            .and_then(|head| self.commits.iter().position(|commit| &commit.hash == head));
        self.expanded = None;
    }

    /// Commits reachable from `tips` through their parents, in the original order.
    fn reachable_from<'a>(&self, tips: impl Iterator<Item = &'a str>) -> Vec<CommitInfo> {
        let hash_to_idx: HashMap<&str, usize> = self
            .all_commits
            .iter()
            .enumerate()
            .map(|(i, commit)| (commit.hash.as_str(), i))
            .collect();

        let mut reachable = HashSet::new();
        let mut queue = VecDeque::new();
        for tip in tips {
            if let Some(&idx) = hash_to_idx.get(tip)
                && reachable.insert(idx)
            {
                queue.push_back(idx);
            }
        }

        while let Some(idx) = queue.pop_front() {
            for parent_hash in &self.all_commits[idx].parent_hashes {
                if let Some(&parent_idx) = hash_to_idx.get(parent_hash.as_str())
                    && reachable.insert(parent_idx)
                {
                    queue.push_back(parent_idx);
                }
            }
        }

        self.all_commits
            .iter()
            .enumerate()
            .filter(|(i, _)| reachable.contains(i))
            .map(|(_, commit)| commit.clone())
            .collect()
    }
}

pub fn format_timestamp(timestamp: i64) -> String {
    use chrono::{Local, TimeZone};
    match Local.timestamp_opt(timestamp, 0).single() {
        Some(date) => date.format("%Y-%m-%d %H:%M").to_string(),
        None => String::from("unknown date"),
    }
}
