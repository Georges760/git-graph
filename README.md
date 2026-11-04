# git-graph

A native git graph visualizer built in Rust with [blit](https://github.com/nicoburniske/blit). It renders a commit graph with branch/merge lines, labels, and metadata, similar to the VS Code Git Graph extension, in a desktop window or in the terminal.

## Features

- Commit graph with colored branch/merge lines: Bezier curves in the window, box-drawing characters in the terminal
- Branch and tag labels
- Commit table: message, author, date, short hash
- Commit details: full message, parents, and changed files with line counts (click a commit in the window, press Enter in the terminal)
- Branch filtering: show a single branch, or hide remote branches
- GitHub author avatars on commit nodes, cached on disk (window only)
- Only the visible rows are built, so long histories stay fast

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

Requires Rust 1.88 or later.

```bash
cargo build --release
```

The window needs a Wayland session, and loads `libwayland-client` and `libxkbcommon` at runtime. blit does not support X11 yet.

blit's desktop runner depends on `blit-executor`, which enables a nightly-only lint feature. `.cargo/config.toml` sets `RUSTC_BOOTSTRAP=blit_executor` so that this one crate builds on a stable toolchain.

## Usage

```bash
# Visualize the repo in the current directory, in a window
git-graph

# Visualize a specific repo
git-graph /path/to/repo

# Use the terminal instead
git-graph --tui
```

### Terminal UI

The terminal UI needs a terminal that supports the kitty keyboard protocol, such as kitty, Ghostty, foot, WezTerm or a recent Alacritty.

| Key | Action |
| --- | --- |
| `↑` `↓` or `j` `k` | Move between commits |
| `PgUp` `PgDn` or `Ctrl-u` `Ctrl-d` | Move by a page |
| `Home` `End` or `g` `G` | Jump to the first or last commit |
| `Enter` | Show or hide the selected commit's details |
| `J` `K` | Scroll the details |
| `Esc` | Close the details |
| `b` | Pick a branch to show |
| `r` | Show or hide remote branches |
| `q` or `Ctrl-c` | Quit |

The mouse wheel scrolls the list, and clicking a commit selects it.

### Avatars

If the repository has a GitHub remote, the window fetches author avatars from the GitHub API in the background. It caches them in `$XDG_CACHE_HOME/git-graph/avatars` (by default `~/.cache/git-graph/avatars`).

Private repositories need a token. Set `GIT_GRAPH_GITHUB_TOKEN`, `GH_TOKEN` or `GITHUB_TOKEN`, or log in with `gh auth login`.

To debug avatar lookup, set `GIT_GRAPH_AVATAR_LOG=1`. You can also run `git-graph --debug-avatars [path]`, which resolves avatars and logs each step without opening a window.

### Checking the UI without a display

Two development options render the UIs offscreen:

```bash
# The window as a PNG. Clicks are replayed in order, in logical pixels.
git-graph --screenshot out.png [--size 1200x700] [--scale 2] [--click X,Y]... [PATH]

# The terminal UI as plain text, after replaying keys.
git-graph --tui-snapshot [--size 120x30] [--key j] [--key enter]... [PATH]
```

Screenshots only use avatars already in the cache, and never access the network.

## Architecture

1. **`git.rs`** — Extracts commits, branches, tags, and HEAD from a `git2::Repository`, and loads per-commit diffs on demand
2. **`graph.rs`** — Computes the graph layout: a column and color for each commit, and the line segments between adjacent rows
3. **`model.rs`** — UI-independent state shared by both frontends: branch filter, expanded commit, details cache
4. **`avatar.rs`** — Resolves GitHub author avatars on a background thread, with an on-disk cache
5. **`gui/`** — Desktop frontend on blit's CPU renderer: commit list, graph meshes, inline details, offscreen screenshots
6. **`tui/`** — Terminal frontend: commit list, graph as box-drawing cells, details pane, branch picker

## License

MIT. See [LICENSE](LICENSE).

The graph layout algorithm, color palette and grid constants in `src/graph.rs` are ported from the [Git Graph](https://github.com/mhutchie/vscode-git-graph) VS Code extension by mhutchie. They are based on its last MIT-licensed version (commit `4af8583`, May 2019), whose license is in [licenses/LICENSE-vscode-git-graph](licenses/LICENSE-vscode-git-graph).
