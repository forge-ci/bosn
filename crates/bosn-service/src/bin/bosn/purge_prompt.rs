//! `bosn purge`: the interactive scope chooser and the non-interactive refusal rules.

use std::io::{BufRead, IsTerminal, Read, Write};

use super::purge_plan::Scope;

/// The chooser's options, in display order; the default is marked.
pub(crate) const CHOICES: [Scope; 2] = [Scope::Bosn, Scope::All];
pub(crate) const DEFAULT_CHOICE: usize = 1;

/// How the command gets its scope and its confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Scope and confirmation are both settled; go.
    Run(Scope),
    /// Scope given, ask "proceed?" on the terminal.
    Confirm(Scope),
    /// Ask for the scope on the terminal (choosing it is the confirmation).
    Choose,
}

/// Decide from the flags and whether a terminal is attached. A destructive scope is
/// never guessed: without a terminal, `--scope` is required, and `--yes` unless dry.
pub(crate) fn decide(
    scope: Option<Scope>,
    yes: bool,
    dry_run: bool,
    interactive: bool,
) -> Result<Decision, &'static str> {
    match (scope, interactive) {
        (Some(scope), _) if yes || dry_run => Ok(Decision::Run(scope)),
        (Some(scope), true) => Ok(Decision::Confirm(scope)),
        (Some(_), false) => {
            Err("bosn purge: no terminal to confirm on; pass --yes to purge without asking")
        }
        (None, true) => Ok(Decision::Choose),
        (None, false) => {
            Err("bosn purge: no terminal to choose a scope on; pass --scope bosn|all (and --yes)")
        }
    }
}

pub(crate) fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Key {
    Up,
    Down,
    Space,
    Enter,
    Digit(u8),
    Quit,
    Other,
}

/// Decode one terminal read into keys (arrow keys arrive as `ESC [ A|B`).
pub(crate) fn decode_keys(bytes: &[u8]) -> Vec<Key> {
    let mut keys = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let (key, used) = match &bytes[index..] {
            [0x1b, b'[', b'A', ..] => (Key::Up, 3),
            [0x1b, b'[', b'B', ..] => (Key::Down, 3),
            [b'k', ..] => (Key::Up, 1),
            [b'j', ..] => (Key::Down, 1),
            [b' ', ..] => (Key::Space, 1),
            [b'\r' | b'\n', ..] => (Key::Enter, 1),
            [digit @ b'1'..=b'9', ..] => (Key::Digit(digit - b'0'), 1),
            [0x1b, ..] | [b'q', ..] | [0x03, ..] | [0x04, ..] => (Key::Quit, 1),
            _ => (Key::Other, 1),
        };
        keys.push(key);
        index += used;
    }
    keys
}

/// The chooser's state: one marked option, moved by arrows or space, chosen by Enter or
/// a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Chooser {
    pub(crate) marked: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Pending,
    Chosen(Scope),
    Aborted,
}

impl Default for Chooser {
    fn default() -> Self {
        Self {
            marked: DEFAULT_CHOICE,
        }
    }
}

impl Chooser {
    pub(crate) fn press(&mut self, key: Key) -> Outcome {
        match key {
            Key::Up => self.marked = self.marked.saturating_sub(1),
            Key::Down => self.marked = (self.marked + 1).min(CHOICES.len() - 1),
            Key::Digit(n) if usize::from(n) <= CHOICES.len() => {
                self.marked = usize::from(n) - 1;
                return Outcome::Chosen(CHOICES[self.marked]);
            }
            Key::Enter => return Outcome::Chosen(CHOICES[self.marked]),
            Key::Quit => return Outcome::Aborted,
            Key::Space => self.marked = (self.marked + 1) % CHOICES.len(),
            Key::Digit(_) | Key::Other => {}
        }
        Outcome::Pending
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        CHOICES
            .iter()
            .enumerate()
            .map(|(index, scope)| {
                let mark = if index == self.marked { '*' } else { ' ' };
                format!("  {}) [{mark}] {}", index + 1, scope.label())
            })
            .collect()
    }
}

/// Ask for the scope. `None` means the operator aborted.
pub(crate) fn choose() -> Option<Scope> {
    eprintln!("bosn purge: what should be removed? (arrows/space or 1-2, Enter to confirm)");
    match RawMode::enter() {
        Some(raw) => choose_raw(&raw),
        None => choose_line(),
    }
}

fn choose_raw(_raw: &RawMode) -> Option<Scope> {
    let mut chooser = Chooser::default();
    let mut stderr = std::io::stderr();
    let draw = |chooser: &Chooser, stderr: &mut std::io::Stderr| {
        for line in chooser.lines() {
            let _ = write!(stderr, "\r\x1b[2K{line}\r\n");
        }
        let _ = stderr.flush();
    };
    draw(&chooser, &mut stderr);
    let mut buffer = [0u8; 16];
    loop {
        let read = std::io::stdin().read(&mut buffer).ok().filter(|n| *n > 0)?;
        for key in decode_keys(&buffer[..read]) {
            let outcome = chooser.press(key);
            let _ = write!(stderr, "\x1b[{}A", CHOICES.len());
            draw(&chooser, &mut stderr);
            match outcome {
                Outcome::Pending => {}
                Outcome::Chosen(scope) => return Some(scope),
                Outcome::Aborted => return None,
            }
        }
    }
}

/// The fallback where the terminal cannot be put in raw mode: a numbered line prompt.
fn choose_line() -> Option<Scope> {
    let chooser = Chooser::default();
    for line in chooser.lines() {
        eprintln!("{line}");
    }
    eprint!("choice [{}]: ", DEFAULT_CHOICE + 1);
    let answer = read_line()?;
    match answer.trim() {
        "" => Some(CHOICES[DEFAULT_CHOICE]),
        "1" => Some(CHOICES[0]),
        "2" => Some(CHOICES[1]),
        _ => None,
    }
}

/// "Proceed? [y/N]" on the terminal.
pub(crate) fn confirm(scope: Scope) -> bool {
    eprint!("bosn purge: remove {}? [y/N]: ", scope.label());
    read_line().is_some_and(|answer| matches!(answer.trim(), "y" | "Y" | "yes"))
}

fn read_line() -> Option<String> {
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer).ok()?;
    Some(answer)
}

/// Unbuffered, unechoed terminal input for the chooser, restored on drop. Unix only, via
/// `stty` on the controlling terminal; elsewhere the line prompt is used.
struct RawMode {
    saved: String,
}

impl RawMode {
    fn enter() -> Option<Self> {
        if !cfg!(unix) {
            return None;
        }
        let saved = stty(&["-g"])?;
        stty(&["-icanon", "-echo", "min", "1", "time", "0"])?;
        Some(Self {
            saved: saved.trim().to_owned(),
        })
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = stty(&[self.saved.as_str()]);
    }
}

fn stty(args: &[&str]) -> Option<String> {
    let tty = std::fs::File::open("/dev/tty").ok()?;
    let output = std::process::Command::new("stty")
        .args(args)
        .stdin(tty)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}
