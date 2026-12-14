//! The file chooser behind the faceplate's LOAD key, with no new dependency.
//! Neither Slint nor AURA (1e7a78a) offers one, and a file-dialog crate
//! would be a new dependency, so the plugin runs the system's own chooser as
//! a separate program and reads the path it prints:
//!
//! - macOS: `osascript`, AppleScript's `choose file`, which every Mac has.
//! - Linux: `zenity --file-selection` (GNOME and most GTK desktops), or if
//!   there is no zenity or GTK cannot start, `kdialog --getopenfilename` (KDE).
//!
//! The chooser waits for the user, so it runs on a thread of its own, never
//! the editor's or the audio thread. Nothing goes through a shell: the
//! program and its arguments are fixed, and the path comes back on its
//! standard output. The thread waits on an [`Open`], which the editor closes
//! when it goes: that ends the chooser program, and the thread finds that
//! nothing was chosen.

use std::io::{self, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// What the user did with the chooser.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    /// They chose this file.
    File(PathBuf),
    /// They closed the chooser without choosing.
    Nothing,
    /// No chooser program could be started on this system.
    NoChooser,
    /// The chooser ran but failed, for this reason.
    Failed(String),
}

/// One way to ask the system for a file: a program and its arguments.
#[derive(Debug, PartialEq, Eq)]
struct Chooser {
    program: &'static str,
    args: Vec<String>,
    /// The exit code it finishes with when closed without a choice, if it
    /// has one of its own.
    closed_code: Option<i32>,
}

/// The chooser program a thread waits on, if one is open, so that another
/// thread can end it.
#[derive(Debug, Default)]
pub struct Open(Mutex<OpenState>);

#[derive(Debug, Default)]
struct OpenState {
    child: Option<Child>,
    /// Closed for good: a chooser started from now on is ended at once.
    closed: bool,
}

impl Open {
    fn state(&self) -> MutexGuard<'_, OpenState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends the chooser program that is open, and any started later. The
    /// thread waiting on it finds that nothing was chosen.
    pub fn close(&self) {
        let child = {
            let mut state = self.state();
            state.closed = true;
            state.child.take()
        };
        if let Some(child) = child {
            end(child);
        }
    }
}

fn end(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// The choosers to try, in order, for a chooser titled `title`. `title`
/// must not hold a double quote: AppleScript would read it as the string's
/// end.
#[cfg(target_os = "macos")]
fn choosers(title: &str) -> Vec<Chooser> {
    // `activate` brings the chooser in front of the host's windows.
    let script = format!("POSIX path of (choose file with prompt \"{title}\")");
    // AppleScript finishes with code 1 for every error, so a closed chooser
    // is told by its "-128" alone.
    vec![Chooser {
        program: "/usr/bin/osascript",
        args: vec!["-e".into(), "activate".into(), "-e".into(), script],
        closed_code: None,
    }]
}

#[cfg(all(unix, not(target_os = "macos")))]
fn choosers(title: &str) -> Vec<Chooser> {
    vec![
        Chooser {
            program: "zenity",
            args: vec![
                "--file-selection".into(),
                format!("--title={title}"),
                "--file-filter=WAV files | *.wav *.WAV *.wave *.WAVE".into(),
                "--file-filter=All files | *".into(),
            ],
            closed_code: Some(1),
        },
        Chooser {
            program: "kdialog",
            args: vec![
                "--title".into(),
                title.into(),
                "--getopenfilename".into(),
                ".".into(),
                "*.wav *.WAV *.wave *.WAVE|WAV files".into(),
            ],
            closed_code: Some(1),
        },
    ]
}

#[cfg(not(unix))]
fn choosers(_title: &str) -> Vec<Chooser> {
    Vec::new()
}

/// Asks the user for a WAV file with the system's chooser, titled `title`,
/// and waits for the answer, or for `open` to be closed. Not for the
/// editor's thread or the audio thread: it waits for as long as the user
/// takes.
#[must_use]
pub fn choose_wav(title: &str, open: &Open) -> Chosen {
    first_answer(
        choosers(title)
            .into_iter()
            .map(|chooser| run(Command::new(chooser.program).args(&chooser.args), chooser.closed_code, open)),
    )
}

/// What one chooser program answered.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    /// What the user did with it.
    Chosen(Chosen),
    /// Its toolkit could not start, for this reason.
    CouldNotStart(String),
}

/// The answer of the first chooser that ran, trying each in turn while one
/// is not on this system or could not start; if none ran, why the last one
/// tried could not start, if any was found.
fn first_answer(tries: impl IntoIterator<Item = io::Result<Answer>>) -> Chosen {
    let mut none = Chosen::NoChooser;
    for tried in tries {
        match tried {
            Ok(Answer::Chosen(chosen)) => return chosen,
            Ok(Answer::CouldNotStart(why)) => none = Chosen::Failed(why),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Chosen::Failed(e.to_string()),
        }
    }
    none
}

/// Runs a chooser program, kept in `open` while it runs, and reads its
/// answer. A chooser ended by [`Open::close`] chose nothing.
fn run(command: &mut Command, closed_code: Option<i32>, open: &Open) -> io::Result<Answer> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    {
        let mut state = open.state();
        if state.closed {
            drop(state);
            end(child);
            return Ok(Answer::Chosen(Chosen::Nothing));
        }
        state.child = Some(child);
    }
    // Both are read to their end, together, so neither fills and stalls
    // the chooser; they end when it does.
    let (out, err) = std::thread::scope(|scope| {
        let err = scope.spawn(|| read_all(stderr));
        (read_all(stdout), err.join().unwrap_or_default())
    });
    let Some(mut child) = open.state().child.take() else { return Ok(Answer::Chosen(Chosen::Nothing)) };
    let status = child.wait()?;
    Ok(answer(&out, &err, status.code(), closed_code))
}

fn read_all(pipe: Option<impl Read>) -> Vec<u8> {
    let mut bytes = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut bytes);
    }
    bytes
}

/// What GTK and Qt print when they cannot start, as zenity and kdialog
/// finish then with the same code 1 as a closed chooser: GTK's `gtk_init`
/// says "cannot open display: …", Qt's xcb plugin "could not connect to
/// display", and Qt then that no platform plugin could be initialized.
/// Each with the reason the grain screen gives, short enough to fit it, in
/// the order they are looked for.
const COULD_NOT_START: [(&str, &str); 3] = [
    ("could not connect to display", "cannot open display"),
    ("cannot open display", "cannot open display"),
    ("no qt platform plugin could be initialized", "no Qt platform plugin"),
];

/// `line` without the prefix GLib logs a warning with, if it has one:
/// "(program:pid): ", "Domain-LEVEL **: " and a "HH:MM:SS.mmm: " time.
fn message(line: &str) -> &str {
    let rest = line.strip_prefix('(').and_then(|rest| rest.split_once("): ")).map_or(line, |(_, rest)| rest);
    let Some((domain, rest)) = rest.split_once(" **: ") else { return line };
    if domain.is_empty() || domain.contains(char::is_whitespace) {
        return line;
    }
    match rest.split_once(": ") {
        Some((time, said)) if !time.is_empty() && time.bytes().all(|b| b.is_ascii_digit() || b == b':' || b == b'.') => {
            said
        }
        _ => rest,
    }
}

/// What a chooser's answer means: what it printed on its standard output
/// and error, the code it finished with, and `closed_code`, the code it
/// finishes with when closed without a choice, if it has one.
fn answer(stdout: &[u8], stderr: &[u8], code: Option<i32>, closed_code: Option<i32>) -> Answer {
    // One path, then a line end.
    let mut path = stdout;
    while let [rest @ .., b'\n' | b'\r'] = path {
        path = rest;
    }
    if code == Some(0) && !path.is_empty() {
        return Answer::Chosen(Chosen::File(path_from(path)));
    }
    let error = String::from_utf8_lossy(stderr);
    let lines = || error.lines().map(str::trim).rev();
    let starting = COULD_NOT_START
        .iter()
        .find(|(marker, _)| lines().any(|line| line.to_ascii_lowercase().contains(*marker)))
        .map(|&(_, why)| why);
    if let Some(why) = starting {
        return Answer::CouldNotStart(why.to_owned());
    }
    // A closed chooser: AppleScript reports "User canceled. (-128)"; zenity
    // and kdialog finish with code 1 and print no path, whatever GTK or Qt
    // warned about on the way.
    if error.contains("-128") || (closed_code.is_some() && code == closed_code && path.is_empty()) {
        return Answer::Chosen(Chosen::Nothing);
    }
    // The last line says why; the ones before are often warnings.
    Answer::Chosen(match lines().find(|line| !line.is_empty()) {
        Some(why) => Chosen::Failed(message(why).to_owned()),
        None => Chosen::Nothing,
    })
}

#[cfg(unix)]
fn path_from(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
fn path_from(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the user did, as a chooser that ran answers it.
    fn chose(chosen: Chosen) -> Answer {
        Answer::Chosen(chosen)
    }

    #[test]
    fn a_chosen_path_is_read_whole() {
        assert_eq!(
            answer(b"/Users/me/Samples/Pad loop.wav\n", b"", Some(0), None),
            chose(Chosen::File(PathBuf::from("/Users/me/Samples/Pad loop.wav")))
        );
        // Only the line end goes: a name may end in spaces.
        assert_eq!(
            answer(b"/tmp/odd name \r\n", b"", Some(0), Some(1)),
            chose(Chosen::File(PathBuf::from("/tmp/odd name ")))
        );
    }

    #[test]
    fn a_closed_chooser_chooses_nothing() {
        assert_eq!(
            answer(b"", b"0:84: execution error: User canceled. (-128)\n", Some(1), None),
            chose(Chosen::Nothing)
        );
        assert_eq!(answer(b"", b"", Some(1), Some(1)), chose(Chosen::Nothing));
        assert_eq!(answer(b"\n", b"", Some(0), Some(1)), chose(Chosen::Nothing));
        // GTK warns on every run; a zenity closed with code 1 still chose
        // nothing.
        let gtk = b"Gtk-Message: 10:21:07.123: GtkDialog mapped without a transient parent. This is discouraged.\n";
        assert_eq!(answer(b"", gtk, Some(1), Some(1)), chose(Chosen::Nothing));
    }

    #[test]
    fn a_failing_chooser_says_why() {
        // One line, the last that says anything.
        assert_eq!(
            answer(b"", b"Gtk-Message: no transient parent\n  Failed to load module \"canberra\" \n\n", Some(255), Some(1)),
            chose(Chosen::Failed("Failed to load module \"canberra\"".to_owned()))
        );
        // AppleScript finishes with code 1 for any error.
        assert_eq!(
            answer(b"", b"0:12: execution error: Not authorized. (-1743)\n", Some(1), None),
            chose(Chosen::Failed("0:12: execution error: Not authorized. (-1743)".to_owned()))
        );
    }

    /// zenity and kdialog finish with code 1 when GTK or Qt cannot reach a
    /// display, as when closed: that is not a choice of nothing, and the
    /// reason is said without the toolkit's log prefix.
    #[test]
    fn a_chooser_that_cannot_start_says_why() {
        let gtk = b"Gtk-Message: 12:00:00.000: GtkDialog mapped without a transient parent. This is discouraged.\n\
                    (zenity:1234): Gtk-WARNING **: 12:00:00.000: cannot open display: :0\n";
        assert_eq!(answer(b"", gtk, Some(1), Some(1)), Answer::CouldNotStart("cannot open display".to_owned()));
        let qt = b"qt.qpa.xcb: could not connect to display \nqt.qpa.plugin: Could not load the Qt platform plugin \"xcb\" in \"\" even though it was found.\nThis application failed to start because no Qt platform plugin could be initialized. Reinstalling the application may fix this problem.\n\nAvailable platform plugins are: wayland, xcb.\n";
        assert_eq!(answer(b"", qt, Some(1), Some(1)), Answer::CouldNotStart("cannot open display".to_owned()));
        let no_plugin = b"This application failed to start because no Qt platform plugin could be initialized. Reinstalling the application may fix this problem.\n";
        assert_eq!(answer(b"", no_plugin, Some(1), Some(1)), Answer::CouldNotStart("no Qt platform plugin".to_owned()));
    }

    /// A GLib warning is told by its message alone.
    #[test]
    fn a_failure_drops_the_glib_prefix() {
        let critical = b"(zenity:1234): Gtk-CRITICAL **: 12:00:00.000: gtk_file_chooser_add_filter: assertion 'filter' failed\n";
        assert_eq!(
            answer(b"", critical, Some(255), Some(1)),
            chose(Chosen::Failed("gtk_file_chooser_add_filter: assertion 'filter' failed".to_owned()))
        );
        let untimed = b"GLib-GIO-WARNING **: no such interface\n";
        assert_eq!(answer(b"", untimed, Some(255), Some(1)), chose(Chosen::Failed("no such interface".to_owned())));
        // Anything else is said as it is.
        let plain = b"(stray) words **: kept: whole\n";
        assert_eq!(answer(b"", plain, Some(255), Some(1)), chose(Chosen::Failed("(stray) words **: kept: whole".to_owned())));
    }

    /// The first chooser that runs answers; one that is missing or cannot
    /// start passes to the next, and the last reason not to start is told.
    #[test]
    fn the_first_chooser_that_runs_answers() {
        let missing = || Err(io::Error::from(io::ErrorKind::NotFound));
        let no_display = |why: &str| Ok(Answer::CouldNotStart(why.to_owned()));
        let file = Chosen::File(PathBuf::from("/tmp/a.wav"));
        assert_eq!(first_answer([no_display("zenity"), Ok(chose(Chosen::Nothing))]), Chosen::Nothing);
        assert_eq!(first_answer([missing(), Ok(chose(Chosen::File(PathBuf::from("/tmp/a.wav"))))]), file);
        assert_eq!(first_answer([no_display("zenity"), missing()]), Chosen::Failed("zenity".to_owned()));
        assert_eq!(first_answer([no_display("zenity"), no_display("kdialog")]), Chosen::Failed("kdialog".to_owned()));
        assert_eq!(first_answer([missing(), missing()]), Chosen::NoChooser);
        let denied = || Err(io::Error::from(io::ErrorKind::PermissionDenied));
        assert!(matches!(first_answer([denied(), Ok(chose(Chosen::Nothing))]), Chosen::Failed(_)));
    }

    /// Closing the `Open` ends the chooser waited on, and any started after,
    /// and the wait finds that nothing was chosen.
    #[cfg(unix)]
    #[test]
    fn a_closed_chooser_is_ended_and_chooses_nothing() {
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let open = Arc::new(Open::default());
        let started = Instant::now();
        let waiting = std::thread::spawn({
            let open = Arc::clone(&open);
            move || run(Command::new("sleep").arg("30"), Some(1), &open)
        });
        while open.state().child.is_none() {
            assert!(started.elapsed() < Duration::from_secs(10), "the stand-in chooser never started");
            std::thread::yield_now();
        }
        open.close();
        assert_eq!(waiting.join().expect("the waiting thread").expect("it ran"), chose(Chosen::Nothing));
        assert!(started.elapsed() < Duration::from_secs(10), "the chooser was not ended");
        assert!(open.state().child.is_none());

        // Closed for good: the next chooser is ended as it starts.
        let next = run(Command::new("sleep").arg("30"), Some(1), &open).expect("it ran");
        assert_eq!(next, chose(Chosen::Nothing));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// The title goes in as one argument, never through a shell, and each
    /// system tries the chooser it has.
    #[test]
    fn each_system_has_its_chooser() {
        let found = choosers("Load a WAV sample into Osc A");
        #[cfg(target_os = "macos")]
        {
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].program, "/usr/bin/osascript");
            assert!(found[0].args[3].contains("choose file with prompt \"Load a WAV sample into Osc A\""));
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let programs: Vec<&str> = found.iter().map(|c| c.program).collect();
            assert_eq!(programs, ["zenity", "kdialog"]);
            assert!(found[0].args.contains(&"--title=Load a WAV sample into Osc A".to_owned()));
        }
        #[cfg(not(unix))]
        assert!(found.is_empty());
    }
}
