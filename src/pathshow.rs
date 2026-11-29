//! How a path is SHOWN to a person — in an error's `-->` line, a loader or package
//! message, `helix check --json`, `helix jit-explain`, a lint note.
//!
//! The loader keeps every module under its canonical path, because a canonical path is an
//! identity: two spellings of one file are one module, a symlinked cycle is seen as a cycle,
//! and a confinement check compares like with like. On Windows `std::fs::canonicalize`
//! answers in the *verbatim* form, `\\?\C:\proj\app.helix`, which is what the Win32 API
//! uses internally but not what anyone types, sees in Explorer, or can always paste back:
//! every error Helix printed on Windows began `--> \\?\C:\…`.
//!
//! So the canonical path stays what the program COMPARES, and this is what it SHOWS. A
//! verbatim prefix is removed only where the shorter spelling names exactly the same file:
//!
//! - `\\?\C:\…` becomes `C:\…`, and `\\?\UNC\server\share\…` becomes `\\server\share\…`;
//! - anything else is shown verbatim: a verbatim path is taken literally, and the same text
//!   without the prefix is parsed by Win32, which can make it a different path. That is the
//!   case for a path of 260 UTF-16 units or more (Win32's `MAX_PATH`), a component that is
//!   `.` or `..`, empty, or ends in a dot or a space (Win32 drops those), a reserved device
//!   name (`NUL`, `CON`, `COM1`, … with or without an extension), and a character Win32
//!   gives a meaning to or refuses (`/`, `:`, `*`, `?`, `"`, `<`, `>`, `|`, control
//!   characters). A device path (`\\.\`), a volume GUID path and any other verbatim form
//!   are left as they are.
//!
//! The rule is a pure function of the text ([`strip_verbatim`]), so its tests run on every
//! platform; it is APPLIED only on Windows ([`shown_str`]), because on any other system
//! `\\?\C:\x` is an ordinary (if odd) relative file name that must be shown as it is.
//!
//! Written here rather than taken from a crate: `dunce` does the same for the drive form
//! (it is already in the lock file, through `wry`, for the desktop feature only), but it
//! keeps UNC paths verbatim and its rule compiles only on Windows, so nothing on the Linux
//! CI legs would test the function the Windows build depends on.

use std::borrow::Cow;
use std::path::Path;

/// Win32's `MAX_PATH`, which counts the terminating NUL: a path the classic API accepts
/// has at most 259 UTF-16 units.
const MAX_PATH: usize = 260;

/// `s` without its verbatim prefix, when the result names exactly the same path; `None`
/// when `s` is not verbatim or stripping could change what it names. Platform-independent.
pub fn strip_verbatim(s: &str) -> Option<String> {
    let rest = s.strip_prefix(r"\\?\")?;
    let (head, tail) = if let Some(unc) = rest.strip_prefix(r"UNC\") {
        // `server\share` then the path within the share.
        let mut parts = unc.splitn(3, '\\');
        let server = parts.next()?;
        let share = parts.next()?;
        if !valid_component(server) || !valid_component(share) {
            return None;
        }
        (format!(r"\\{server}\{share}"), parts.next())
    } else {
        let b = rest.as_bytes();
        if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
            return None; // `\\?\Volume{…}\`, `\\?\GLOBALROOT\…`, `\\?\C:` and the like
        }
        (rest.get(..2)?.to_string(), Some(rest.get(3..)?))
    };
    let mut out = head;
    match tail {
        // The root of a drive (`\\?\C:\`) or of a share with a trailing separator.
        Some("") => out.push('\\'),
        Some(t) => {
            if !t.split('\\').all(valid_component) {
                return None;
            }
            out.push('\\');
            out.push_str(t);
        }
        // `\\?\UNC\server\share`, the share itself.
        None => {}
    }
    if out.encode_utf16().count() >= MAX_PATH {
        return None;
    }
    Some(out)
}

/// Whether Win32 reads `c`, as one component of a path, as exactly `c`.
fn valid_component(c: &str) -> bool {
    if c.is_empty() || c == "." || c == ".." || c.ends_with('.') || c.ends_with(' ') {
        return false;
    }
    if c.chars().any(|ch| {
        (ch as u32) < 0x20 || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
    }) {
        return false;
    }
    !reserved_device(c)
}

/// `NUL`, `con.txt`, `COM1 .log`, `LPT¹`, `CONIN$`: names Win32 opens as a device whatever
/// directory they are in. The stem is what counts (up to the first dot, trailing spaces
/// ignored), in any letter case.
fn reserved_device(c: &str) -> bool {
    let stem = c.split('.').next().unwrap_or(c).trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let mut chars = upper.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    let digit: Vec<char> = chars.collect();
    (prefix == "COM" || prefix == "LPT")
        && matches!(digit.as_slice(), [d] if d.is_ascii_digit() || matches!(d, '¹' | '²' | '³'))
}

/// A path string as it is shown: [`strip_verbatim`] applied on Windows, the text itself
/// everywhere else.
pub fn shown_str(s: &str) -> Cow<'_, str> {
    if cfg!(windows)
        && let Some(short) = strip_verbatim(s)
    {
        return Cow::Owned(short);
    }
    Cow::Borrowed(s)
}

/// A path as it is shown. A path that is not valid Unicode is shown as
/// [`Path::display`] shows it, verbatim prefix and all: nothing here can say that a
/// lossy spelling still names the same file.
pub fn shown(p: &Path) -> String {
    match p.to_str() {
        Some(s) => shown_str(s).into_owned(),
        None => p.display().to_string(),
    }
}

/// A canonical path the way a listing shows it: relative to the working directory when it
/// is under it (`ui/render.helix`), otherwise whole. The comparison is between the two
/// SHOWN forms, so the working directory (which Windows reports as `C:\proj`) still
/// matches a canonical `\\?\C:\proj\ui\render.helix`.
pub fn shown_under_cwd(abs: &str) -> String {
    let full = shown_str(abs);
    let rel = std::env::current_dir().ok().and_then(|cwd| {
        let cwd = shown(&cwd);
        Path::new(full.as_ref()).strip_prefix(&cwd).ok().map(|r| r.display().to_string())
    });
    rel.unwrap_or_else(|| full.into_owned())
}

/// `path.shown()` in place of `path.display()` wherever a path may be canonical.
pub trait ShowPath {
    fn shown(&self) -> String;
}

impl ShowPath for Path {
    fn shown(&self) -> String {
        shown(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(s: &str) -> Option<String> {
        strip_verbatim(s)
    }

    #[test]
    fn a_drive_path_loses_its_verbatim_prefix() {
        assert_eq!(strip(r"\\?\C:\proj\app.helix").as_deref(), Some(r"C:\proj\app.helix"));
        assert_eq!(strip(r"\\?\d:\a\helix\tests\corpus\l4.helix").as_deref(), Some(r"d:\a\helix\tests\corpus\l4.helix"));
        assert_eq!(strip(r"\\?\C:\").as_deref(), Some(r"C:\"));
        // Non-ASCII names are ordinary names.
        assert_eq!(strip(r"\\?\C:\Users\Zoë\données.helix").as_deref(), Some(r"C:\Users\Zoë\données.helix"));
    }

    #[test]
    fn a_unc_path_becomes_a_plain_unc_path() {
        assert_eq!(strip(r"\\?\UNC\server\share\lib\x.helix").as_deref(), Some(r"\\server\share\lib\x.helix"));
        assert_eq!(strip(r"\\?\UNC\server\share").as_deref(), Some(r"\\server\share"));
        assert_eq!(strip(r"\\?\UNC\server\share\").as_deref(), Some(r"\\server\share\"));
        // No share, or an empty server: not a UNC path Win32 can name.
        assert_eq!(strip(r"\\?\UNC\server"), None);
        assert_eq!(strip(r"\\?\UNC\\share\x"), None);
    }

    #[test]
    fn what_is_not_verbatim_is_not_touched() {
        for s in [r"C:\proj\app.helix", r"\\server\share\x", "/home/u/app.helix", "app.helix", "<repl>", ""] {
            assert_eq!(strip(s), None, "{s}");
            assert_eq!(shown_str(s), s, "{s}");
        }
    }

    #[test]
    fn other_verbatim_forms_stay_verbatim() {
        for s in [
            r"\\?\Volume{0b1e2a3c-0000-0000-0000-100000000000}\x.helix",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\x",
            r"\\?\C:",
            r"\\?\CC:\x",
            r"\\?\1:\x",
            r"\\.\C:\x",
            r"\\.\pipe\helix",
        ] {
            assert_eq!(strip(s), None, "{s}");
        }
    }

    #[test]
    fn a_name_win32_would_read_differently_stays_verbatim() {
        for s in [
            r"\\?\C:\proj\..\app.helix",
            r"\\?\C:\proj\.\app.helix",
            r"\\?\C:\proj\\app.helix",
            r"\\?\C:\proj\app.",
            r"\\?\C:\proj\app ",
            r"\\?\C:\a/b\app.helix",
            r"\\?\C:\a\b:stream",
            r"\\?\C:\a\what?.helix",
            r"\\?\C:\a\x*.helix",
            r#"\\?\C:\a\"q".helix"#,
            r"\\?\C:\a\<x>",
            r"\\?\C:\a\x|y",
            "\\\\?\\C:\\a\\tab\there",
            r"\\?\C:\proj\NUL",
            r"\\?\C:\proj\nul.txt",
            r"\\?\C:\proj\Con",
            r"\\?\C:\proj\COM1.log",
            r"\\?\C:\proj\lpt9",
            r"\\?\C:\proj\COM¹",
            r"\\?\C:\proj\aux .helix",
            r"\\?\C:\proj\CONOUT$",
            r"\\?\UNC\server\share\NUL",
            r"\\?\UNC\ser:ver\share\x",
        ] {
            assert_eq!(strip(s), None, "{s}");
        }
        // Names that only look like those are names.
        assert_eq!(strip(r"\\?\C:\proj\console.helix").as_deref(), Some(r"C:\proj\console.helix"));
        assert_eq!(strip(r"\\?\C:\proj\COM10").as_deref(), Some(r"C:\proj\COM10"));
        assert_eq!(strip(r"\\?\C:\proj\.helix\cache").as_deref(), Some(r"C:\proj\.helix\cache"));
        assert_eq!(strip(r"\\?\C:\proj\a.b.c").as_deref(), Some(r"C:\proj\a.b.c"));
    }

    #[test]
    fn a_path_win32_could_not_hold_stays_verbatim() {
        // `C:\` + name: 3 + n units. 259 is the longest MAX_PATH allows.
        let fits = format!(r"\\?\C:\{}", "a".repeat(256));
        assert_eq!(strip(&fits).map(|s| s.len()), Some(259));
        let over = format!(r"\\?\C:\{}", "a".repeat(257));
        assert_eq!(strip(&over), None);
        // Counted in UTF-16 units, which is what Win32 counts: '𝄞' is two, so 129 of them
        // are 261 units with the `C:\` (and only 132 chars).
        let wide = format!(r"\\?\C:\{}", "𝄞".repeat(129));
        assert_eq!(strip(&wide), None);
        let wide_fits = format!(r"\\?\C:\{}", "𝄞".repeat(128));
        assert!(strip(&wide_fits).is_some());
        let unc = format!(r"\\?\UNC\s\h\{}", "a".repeat(260));
        assert_eq!(strip(&unc), None);
    }

    /// What every error on the Windows CI leg printed, and what it prints now. Runs on every
    /// platform through the pure rule; on Windows it also pins that the rule is applied.
    #[test]
    fn the_diagnostic_line_shows_the_path_a_person_would_type() {
        let canon = r"\\?\D:\a\helix\helix\tests\corpus\l4.helix";
        let e = crate::error::HelixError::new("Helix has no `0x…` literals", 1, 5);
        let out = e.render("x = 0x10\n", canon);
        if cfg!(windows) {
            assert!(out.contains(r"  --> D:\a\helix\helix\tests\corpus\l4.helix:1:5"), "{out}");
            assert!(!out.contains(r"\\?\"), "{out}");
        } else {
            // A Unix file may really be called that; it is shown as it is.
            assert!(out.contains(&format!("  --> {canon}:1:5")), "{out}");
        }
        assert_eq!(strip(canon).as_deref(), Some(r"D:\a\helix\helix\tests\corpus\l4.helix"));
    }

    /// The real thing on Windows: a canonicalized file is shown without the prefix, and the
    /// shown path still opens the same file.
    #[cfg(windows)]
    #[test]
    fn a_canonical_path_on_windows_is_shown_without_the_prefix() {
        let dir = std::env::temp_dir().join(format!("helix-pathshow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("app.helix");
        std::fs::write(&file, "print(1)\n").unwrap();
        let canon = std::fs::canonicalize(&file).unwrap();
        assert!(canon.to_str().unwrap().starts_with(r"\\?\"), "{}", canon.display());
        let shown = canon.shown();
        assert!(!shown.starts_with(r"\\?\"), "{shown}");
        assert_eq!(std::fs::canonicalize(&shown).unwrap(), canon);
        assert_eq!(std::fs::read_to_string(&shown).unwrap(), "print(1)\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn under_cwd_is_relative_only_under_the_working_directory() {
        let cwd = std::env::current_dir().unwrap();
        let inside = cwd.join("x").join("y.helix");
        assert_eq!(shown_under_cwd(inside.to_str().unwrap()), Path::new("x").join("y.helix").display().to_string());
        let outside = if cfg!(windows) { r"Z:\elsewhere\y.helix" } else { "/elsewhere/y.helix" };
        assert_eq!(shown_under_cwd(outside), outside);
    }
}
