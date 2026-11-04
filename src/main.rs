mod avatar;
mod git;
mod graph;
mod gui;
mod model;
mod tui;

use std::path::PathBuf;
use std::process::ExitCode;

use model::Model;

const USAGE: &str = "\
usage: git-graph [--tui] [PATH]
       git-graph --debug-avatars [PATH]

development:
       git-graph --screenshot OUT.png [--size WIDTHxHEIGHT] [--scale N] [--click X,Y]... [PATH]
       git-graph --tui-snapshot [--size COLUMNSxROWS] [--key KEY]... [PATH]";

enum Mode {
    Gui,
    Tui,
    DebugAvatars,
    Screenshot(PathBuf, gui::screenshot::Options),
    TuiSnapshot {
        columns: u16,
        rows: u16,
        keys: Vec<String>,
    },
}

struct Args {
    mode: Mode,
    path: Option<PathBuf>,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut path = None;
    let mut tui = false;
    let mut debug_avatars = false;
    let mut tui_snapshot = false;
    let mut size: Option<(u32, u32)> = None;
    let mut keys = Vec::new();
    let mut screenshot = gui::screenshot::Options {
        width: 1200,
        height: 700,
        scale: 1.0,
        clicks: Vec::new(),
    };
    let mut screenshot_path = None;
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => return Err(String::new()),
            "--tui" => tui = true,
            "--debug-avatars" => debug_avatars = true,
            "--screenshot" => screenshot_path = Some(PathBuf::from(value("--screenshot")?)),
            "--tui-snapshot" => tui_snapshot = true,
            "--key" => keys.push(value("--key")?),
            "--size" => {
                let text = value("--size")?;
                size = Some(
                    text.split_once('x')
                        .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                        .ok_or_else(|| format!("invalid --size {text}"))?,
                );
            }
            "--scale" => {
                let scale = value("--scale")?;
                screenshot.scale = scale
                    .parse()
                    .map_err(|_| format!("invalid --scale {scale}"))?;
            }
            "--click" => {
                let point = value("--click")?;
                let click = point
                    .split_once(',')
                    .and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)))
                    .ok_or_else(|| format!("invalid --click {point}"))?;
                screenshot.clicks.push(click);
            }
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}")),
            _ if path.is_none() => path = Some(PathBuf::from(arg)),
            _ => return Err(format!("unexpected argument {arg}")),
        }
    }
    let mode = if let Some(output) = screenshot_path {
        if let Some((width, height)) = size {
            screenshot.width = width;
            screenshot.height = height;
        }
        Mode::Screenshot(output, screenshot)
    } else if tui_snapshot {
        let (columns, rows) = size.unwrap_or((120, 30));
        let cells = |value: u32| {
            u16::try_from(value).map_err(|_| format!("terminal size {value} is too large"))
        };
        Mode::TuiSnapshot {
            columns: cells(columns)?,
            rows: cells(rows)?,
            keys,
        }
    } else if debug_avatars {
        Mode::DebugAvatars
    } else if tui {
        Mode::Tui
    } else {
        Mode::Gui
    };
    Ok(Args { mode, path })
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            if !message.is_empty() {
                eprintln!("{message}\n");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };

    let repo_path = match args.path.map_or_else(std::env::current_dir, Ok) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("Failed to get current directory: {error}");
            return ExitCode::FAILURE;
        }
    };
    let repo = match git2::Repository::discover(&repo_path) {
        Ok(repo) => repo,
        Err(error) => {
            eprintln!(
                "Failed to open git repository at {}: {error}",
                repo_path.display()
            );
            return ExitCode::FAILURE;
        }
    };

    let repo_name = repo
        .workdir()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("Git Graph")
        .to_owned();
    let workdir = repo.workdir().unwrap_or_else(|| repo.path()).to_path_buf();
    let data = git::extract(&repo);

    match args.mode {
        Mode::DebugAvatars => {
            avatar::debug_avatar_loading(&workdir, &data.commits);
            ExitCode::SUCCESS
        }
        Mode::Screenshot(output, options) => {
            match gui::screenshot::capture(Model::new(data, workdir), &output, &options) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("Failed to render screenshot: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        Mode::TuiSnapshot {
            columns,
            rows,
            keys,
        } => match tui::snapshot(Model::new(data, workdir), repo_name, columns, rows, &keys) {
            Ok(screen) => {
                print!("{screen}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("Failed to render snapshot: {error}");
                ExitCode::FAILURE
            }
        },
        Mode::Gui => match gui::run(
            Model::new(data, workdir),
            format!("Git Graph - {repo_name}"),
        ) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Failed to run application: {error}");
                ExitCode::FAILURE
            }
        },
        Mode::Tui => match tui::run(Model::new(data, workdir), repo_name) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Failed to run terminal UI: {error}");
                ExitCode::FAILURE
            }
        },
    }
}
