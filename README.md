# git-graph

A native desktop git graph visualizer built in Rust with [egui](https://github.com/emilk/egui). Renders a commit graph with branch/merge lines, labels, and metadata — similar to the VS Code Git Graph extension, but as a standalone app.

## Features

- Commit graph with colored branch/merge lines and Bezier curves
- Branch and tag labels as colored badges
- Commit table: message, date, author, short hash
- Click a commit to expand its details: full message, parents, and changed files with line counts
- Branch filtering: show a single branch, or hide remote branches
- GitHub author avatars on commit nodes, cached on disk
- Scroll-aware rendering (only draws visible rows)

## Installation

### Nix flake (NixOS / nix)

Add to your flake inputs:

```nix
{
  inputs.git-graph.url = "github:Georges760/git-graph";
}
```

Then add to your packages:

```nix
environment.systemPackages = [
  inputs.git-graph.packages.${pkgs.system}.default
];
```

Or run directly:

```bash
nix run github:Georges760/git-graph
```

### Build from source

Requires Rust 1.88 or later and these system libraries: wayland, libxkbcommon, libGL, vulkan-loader.

```bash
cargo build --release
```

## Usage

```bash
# Visualize the repo in the current directory
git-graph

# Visualize a specific repo
git-graph /path/to/repo
```

### Avatars

If the repository has a GitHub remote, git-graph fetches author avatars from the GitHub API in the background. It caches them in `$XDG_CACHE_HOME/git-graph/avatars` (by default `~/.cache/git-graph/avatars`).

Private repositories need a token. Set `GIT_GRAPH_GITHUB_TOKEN`, `GH_TOKEN` or `GITHUB_TOKEN`, or log in with `gh auth login`.

To debug avatar lookup, set `GIT_GRAPH_AVATAR_LOG=1`. You can also run `git-graph --debug-avatars [path]`, which resolves avatars and logs each step without opening a window.

## Architecture

The app has five modules:

1. **`git.rs`** — Extracts commits, branches, tags, and HEAD from a `git2::Repository`, and loads per-commit diffs on demand
2. **`graph.rs`** — Computes the 2D graph layout (column assignments, colors, branch lines)
3. **`render.rs`** — Paints the graph onto an egui `Painter` (lines, curves, commit dots, avatars)
4. **`app.rs`** — egui `App` implementation: scrollable commit table, ref labels, branch filter, commit details
5. **`avatar.rs`** — Resolves GitHub author avatars on a background thread, with an on-disk cache

## License

MIT. See [LICENSE](LICENSE).

The graph layout algorithm, color palette and grid constants in `src/graph.rs` are ported from the [Git Graph](https://github.com/mhutchie/vscode-git-graph) VS Code extension by mhutchie. They are based on its last MIT-licensed version (commit `4af8583`, May 2019), whose license is in [licenses/LICENSE-vscode-git-graph](licenses/LICENSE-vscode-git-graph).
