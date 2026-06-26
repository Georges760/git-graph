mod app;
mod avatar;
mod git;
mod graph;
mod render;

use eframe::egui;
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let first_arg = args.next();
    let debug_avatars = first_arg.as_deref() == Some("--debug-avatars");
    let repo_path = if debug_avatars {
        args.next().map(PathBuf::from)
    } else {
        first_arg.map(PathBuf::from)
    }
    .unwrap_or_else(|| std::env::current_dir().expect("Failed to get current directory"));

    let repo = git2::Repository::discover(&repo_path).unwrap_or_else(|e| {
        eprintln!(
            "Failed to open git repository at {}: {}",
            repo_path.display(),
            e
        );
        std::process::exit(1);
    });

    let repo_name = repo
        .workdir()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("Git Graph");

    let workdir = repo.workdir().unwrap_or_else(|| repo.path()).to_path_buf();

    let data = git::extract(&repo);
    let all_branches = git::collect_branches(&data.refs);

    if debug_avatars {
        avatar::debug_avatar_loading(&workdir, &data.commits);
        return;
    }

    let window_title = format!("Git Graph - {}", repo_name);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 700.0])
            .with_title(&window_title),
        ..Default::default()
    };

    eframe::run_native(
        &window_title,
        options,
        Box::new(move |_cc| {
            Ok(Box::new(app::GitGraphApp::new(
                data.commits,
                data.refs,
                data.head_hash,
                all_branches,
                workdir,
            )))
        }),
    )
    .unwrap_or_else(|e| {
        eprintln!("Failed to run application: {}", e);
        std::process::exit(1);
    });
}
