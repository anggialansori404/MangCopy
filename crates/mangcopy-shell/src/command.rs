//! Platform-independent command construction for the shell extension.
//!
//! The DLL spawns the sibling `MangCopy.exe` with one of these argument
//! vectors:
//!
//! * copy:  `--copy -- <path>...`
//! * move:  `--move -- <path>...`
//! * paste: `--paste --to <folder>`
//!
//! Spawning itself uses `std::process::Command` with an argument list, so
//! the operating system never sees a hand-built command line. The quoting
//! helpers here implement the documented Windows `CommandLineToArgvW` /
//! MSVC C-runtime rules anyway: they are unit-tested on every platform,
//! they document exactly how an argument would be encoded if a raw
//! command line ever has to be built (e.g. for `CreateProcessW`), and
//! they are used to render a command line for diagnostics.

/// Action requested from the context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellAction {
    Copy,
    Move,
    Paste,
}

impl ShellAction {
    /// Canonical verb name, as reported by `GetCommandString` (`GCS_VERB*`)
    /// and accepted by `InvokeCommand` as a string verb.
    pub fn verb(self) -> &'static str {
        match self {
            ShellAction::Copy => "copy",
            ShellAction::Move => "move",
            ShellAction::Paste => "paste",
        }
    }

    /// Parse a string verb (ASCII case-insensitive). Returns `None` for
    /// anything that is not one of the three supported verbs.
    pub fn from_verb(verb: &str) -> Option<Self> {
        if verb.eq_ignore_ascii_case("copy") {
            Some(ShellAction::Copy)
        } else if verb.eq_ignore_ascii_case("move") {
            Some(ShellAction::Move)
        } else if verb.eq_ignore_ascii_case("paste") {
            Some(ShellAction::Paste)
        } else {
            None
        }
    }

    /// Short help text, as reported by `GetCommandString` (`GCS_HELPTEXT*`).
    pub fn help_text(self) -> &'static str {
        match self {
            ShellAction::Copy => "Copy the selected items with MangCopy",
            ShellAction::Move => "Move the selected items with MangCopy",
            ShellAction::Paste => "Paste into this folder with MangCopy",
        }
    }
}

/// Arguments for `--copy -- <paths...>`.
pub fn copy_args<S: AsRef<str>>(paths: &[S]) -> Vec<String> {
    selection_args("--copy", paths)
}

/// Arguments for `--move -- <paths...>`.
pub fn move_args<S: AsRef<str>>(paths: &[S]) -> Vec<String> {
    selection_args("--move", paths)
}

fn selection_args<S: AsRef<str>>(flag: &str, paths: &[S]) -> Vec<String> {
    let mut args = Vec::with_capacity(paths.len() + 2);
    args.push(flag.to_owned());
    // `--` terminates option parsing in the app, so a path that happens
    // to start with `-` can never be mistaken for a flag.
    args.push("--".to_owned());
    args.extend(paths.iter().map(|p| p.as_ref().to_owned()));
    args
}

/// Arguments for `--paste --to <folder>`.
pub fn paste_args(folder: &str) -> Vec<String> {
    vec!["--paste".to_owned(), "--to".to_owned(), folder.to_owned()]
}

/// Quote a single argument using the Windows `CommandLineToArgvW` rules.
///
/// An argument is quoted only when it is empty or contains a space, a tab
/// or a double quote. Inside a quoted argument:
///
/// * a run of backslashes immediately before a double quote is doubled,
///   and the quote itself is escaped with one more backslash (`\"`);
/// * a run of backslashes at the very end (before the closing quote) is
///   doubled;
/// * backslashes anywhere else are literal and left alone.
///
/// This is the exact inverse of how `CommandLineToArgvW` and the MSVC
/// C runtime split a command line, so the quoted form round-trips.
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.bytes().any(|b| matches!(b, b' ' | b'\t' | b'"')) {
        return arg.to_owned();
    }

    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                // Double the pending backslashes, then escape the quote.
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    // Trailing backslashes sit right before the closing quote: double them
    // so they are not read as escaping it.
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// Build a full Windows command line from a program path and arguments,
/// quoting each piece with [`quote_arg`].
pub fn quote_command_line<S: AsRef<str>>(program: &str, args: &[S]) -> String {
    let mut line = quote_arg(program);
    for arg in args {
        line.push(' ');
        line.push_str(&quote_arg(arg.as_ref()));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_argument_is_not_quoted() {
        assert_eq!(
            quote_arg(r"C:\Users\anggi\file.txt"),
            r"C:\Users\anggi\file.txt"
        );
        assert_eq!(quote_arg("--copy"), "--copy");
        assert_eq!(quote_arg("--"), "--");
    }

    #[test]
    fn empty_argument_becomes_empty_quotes() {
        assert_eq!(quote_arg(""), "\"\"");
    }

    #[test]
    fn spaces_and_tabs_force_quoting() {
        assert_eq!(
            quote_arg(r"C:\Program Files\MangCopy\MangCopy.exe"),
            r#""C:\Program Files\MangCopy\MangCopy.exe""#
        );
        assert_eq!(quote_arg("a\tb"), "\"a\tb\"");
    }

    #[test]
    fn embedded_quote_is_escaped() {
        assert_eq!(quote_arg(r#"say "hi""#), r#""say \"hi\"""#);
        // A quote with no spaces still forces quoting.
        assert_eq!(quote_arg(r#"a"b"#), r#""a\"b""#);
    }

    #[test]
    fn trailing_backslash_is_doubled_when_quoted() {
        // Folder path with a space and a trailing backslash: the final
        // backslash must not escape the closing quote.
        assert_eq!(quote_arg(r"C:\My Folder\"), r#""C:\My Folder\\""#);
        assert_eq!(quote_arg(r"a b\\"), r#""a b\\\\""#);
    }

    #[test]
    fn trailing_backslash_without_quoting_is_left_alone() {
        // No space/quote/tab: no quotes are added, so a single trailing
        // backslash is literal and must not be doubled.
        assert_eq!(quote_arg(r"C:\Folder\"), r"C:\Folder\");
    }

    #[test]
    fn backslashes_before_a_quote_are_doubled() {
        // One backslash + quote -> three backslashes + quote.
        assert_eq!(quote_arg(r#"a\"b"#), r#""a\\\"b""#);
        // Two backslashes + quote -> five backslashes + quote.
        assert_eq!(quote_arg(r#"a\\"b"#), r#""a\\\\\"b""#);
    }

    #[test]
    fn backslashes_not_before_a_quote_are_literal() {
        assert_eq!(quote_arg(r"C:\a b\c\d"), r#""C:\a b\c\d""#);
        assert_eq!(
            quote_arg(r"\\server\share name\file"),
            r#""\\server\share name\file""#
        );
    }

    #[test]
    fn only_backslashes_and_space() {
        assert_eq!(quote_arg(r"\ "), r#""\ ""#);
        assert_eq!(quote_arg(" \\"), r#"" \\""#);
    }

    #[test]
    fn command_line_joins_quoted_pieces() {
        let line = quote_command_line(
            r"C:\Program Files\MangCopy\MangCopy.exe",
            &copy_args(&[r"C:\My Docs\a b.txt", r"D:\plain.txt"]),
        );
        assert_eq!(
            line,
            r#""C:\Program Files\MangCopy\MangCopy.exe" --copy -- "C:\My Docs\a b.txt" D:\plain.txt"#
        );
    }

    #[test]
    fn copy_and_move_args_shape() {
        assert_eq!(copy_args(&["a", "b"]), vec!["--copy", "--", "a", "b"]);
        assert_eq!(move_args(&["a"]), vec!["--move", "--", "a"]);
        // A path that looks like a flag stays behind `--`.
        assert_eq!(copy_args(&["--force"]), vec!["--copy", "--", "--force"]);
    }

    #[test]
    fn paste_args_shape() {
        assert_eq!(
            paste_args(r"C:\My Folder"),
            vec!["--paste", "--to", r"C:\My Folder"]
        );
    }

    #[test]
    fn verb_round_trip_and_case_insensitivity() {
        for action in [ShellAction::Copy, ShellAction::Move, ShellAction::Paste] {
            assert_eq!(ShellAction::from_verb(action.verb()), Some(action));
        }
        assert_eq!(ShellAction::from_verb("COPY"), Some(ShellAction::Copy));
        assert_eq!(ShellAction::from_verb("Paste"), Some(ShellAction::Paste));
        assert_eq!(ShellAction::from_verb("delete"), None);
        assert_eq!(ShellAction::from_verb(""), None);
        assert_eq!(ShellAction::from_verb("copy "), None);
    }
}
