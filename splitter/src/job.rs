//! Runs the `dope-split` command and finds what it wrote.

use crate::wav::Wav;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};

pub const PIECES: [&str; 7] = ["kick", "snare", "toms", "hihat", "ride", "crash", "rest"];

/// The files the command writes for `input`, whether or not they exist yet.
pub fn piece_paths(input: &Path) -> [PathBuf; 7] {
    let stem = input.file_stem().unwrap_or_default().to_string_lossy();
    let folder = input.with_file_name(format!("{stem} pieces"));
    PIECES.map(|p| folder.join(format!("{stem} - {p}.wav")))
}

pub struct Piece {
    pub path: PathBuf,
    pub wav: Wav,
    pub overview: Vec<[f32; 2]>,
}

pub fn load(input: &Path, columns: usize) -> Result<Vec<Piece>, String> {
    let mut pieces = Vec::new();
    for path in piece_paths(input) {
        let say = |e: std::io::Error| format!("{}: {e}", path.display());
        let wav = Wav::open(&path).map_err(say)?;
        let overview = wav.overview(columns).map_err(say)?;
        pieces.push(Piece { path, wav, overview });
    }
    let same = |p: &Piece| (p.wav.frames, p.wav.rate) == (pieces[0].wav.frames, pieces[0].wav.rate);
    if !pieces.iter().all(same) {
        return Err("The pieces have different lengths; split the file again".into());
    }
    Ok(pieces)
}

pub enum Update {
    Progress(f64),
    Done(Result<Vec<Piece>, String>),
}

/// Something running in the background. Dropping it stops the splitter.
pub struct Job {
    updates: Receiver<Update>,
    child: Option<Child>,
}

impl Job {
    pub fn poll(&self) -> Option<Update> {
        self.updates.try_recv().ok()
    }

    /// Open pieces from an earlier split.
    pub fn load(input: PathBuf, columns: usize) -> Self {
        let (send, updates) = channel();
        std::thread::spawn(move || send.send(Update::Done(load(&input, columns))));
        Self { updates, child: None }
    }

    pub fn split(input: PathBuf, replace: bool, columns: usize) -> Result<Self, String> {
        let mut command = Command::new(find_command());
        command.arg("--progress-lines");
        if replace {
            command.arg("--force");
        }
        command.arg("--").arg(&input);
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|e| format!("Could not start dope-split: {e}"))?;
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let (send, updates) = channel();
        std::thread::spawn(move || {
            let mut said = Vec::new();
            for line in stderr.into_iter().flat_map(|s| BufReader::new(s).lines()).map_while(Result::ok) {
                match line.strip_prefix("progress ").and_then(|n| n.parse().ok()) {
                    Some(f) => drop(send.send(Update::Progress(f))),
                    None => said.push(line),
                }
            }
            // The paths are printed last, so their presence means everything was written.
            let mut printed = String::new();
            let _ = stdout.map(|mut s| s.read_to_string(&mut printed));
            let result = if printed.lines().count() == PIECES.len() {
                load(&input, columns)
            } else {
                let why = said.iter().position(|l| l.starts_with("dope-split: ")).map(|i| said[i..].join(" "));
                let why = why.or_else(|| said.last().cloned()).unwrap_or_else(|| "The splitter stopped".into());
                Err(why.trim_start_matches("dope-split: ").to_string())
            };
            let _ = send.send(Update::Done(result));
        });
        Ok(Self { updates, child: Some(child) })
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Beside this program first, so that an install works without `~/.local/bin` on the PATH.
fn find_command() -> PathBuf {
    if let Some(c) = std::env::var_os("DOPE_SPLIT_COMMAND") {
        return c.into();
    }
    let beside = std::env::current_exe().ok().map(|e| e.with_file_name("dope-split"));
    beside.filter(|p| p.is_file()).unwrap_or_else(|| "dope-split".into())
}
