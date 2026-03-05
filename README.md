# git-graph

A native desktop git graph visualizer built in Rust with [egui](https://github.com/emilk/egui). Renders a commit graph with branch/merge lines, labels, and metadata — similar to the VS Code Git Graph extension, but as a standalone app.

## Features

- Commit graph with colored branch/merge lines and Bezier curves
- Branch and tag labels as colored badges
- Commit details: message, author, date, short hash
- Branch filtering
- Expandable commit details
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

Requires Rust (edition 2024) and system libraries: wayland, libxkbcommon, libGL, vulkan-loader.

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

## Architecture

The app has four modules with a one-way data pipeline:

1. **`git.rs`** — Extracts commits, branches, tags, and HEAD from a `git2::Repository`
2. **`graph.rs`** — Computes 2D graph layout (column assignments, colors, branch lines)
3. **`render.rs`** — Paints the graph onto an egui `Painter` (lines, curves, commit dots)
4. **`app.rs`** — egui `App` implementation with scrollable commit table and ref labels

## License

MIT
