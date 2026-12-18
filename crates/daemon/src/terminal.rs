//! The terminal behind den's screens and tabs.
//!
//! dend needs four things from a terminal: open a screen running a command,
//! open a tab next to an existing one, bring a tab forward (best effort, it
//! can never be verified), and know which environment variable tells a
//! session which tab it lives in. Everything terminal-specific lives behind
//! [`Terminal`]; [`Ghostty`] is the only implementation.
//!
//! The contract assumes tab support: a terminal without a way to add a tab to
//! an existing screen cannot host den's tab model yet.

/// A terminal emulator den can drive. All methods build argv vectors; none
/// spawns anything, so they are cheap to test.
pub trait Terminal: Send + Sync {
    fn name(&self) -> &'static str;

    /// A new screen running `command`. `title` becomes the screen title (den
    /// puts its correlation token there); `dir` is the working directory.
    fn new_screen_argv(
        &self,
        title: Option<&str>,
        dir: Option<&std::path::Path>,
        command: &[String],
    ) -> Vec<String>;

    /// A new tab on the screen that owns `screen` (an id from
    /// [`Terminal::screen_env_var`]), running `command`.
    fn new_tab_argv(&self, screen: &str, title: Option<&str>, command: &[String]) -> Vec<String>;

    /// The environment variable a program inside the terminal inherits that
    /// identifies its tab. Its value is validated with [`is_screen_id`]
    /// before it reaches any command line.
    fn screen_env_var(&self) -> &'static str;

    /// Brings the tab forward. Best effort: no terminal can confirm it, so
    /// callers never use it as a source of truth. `None` = not supported.
    fn present_argv(&self, screen: &str) -> Option<Vec<String>>;

    /// The terminfo entry remote hosts need to render this terminal
    /// correctly, if it has one of its own.
    fn terminfo(&self) -> Option<&'static str>;
}

/// The terminal dend drives.
pub fn current() -> &'static dyn Terminal {
    &Ghostty
}

pub struct Ghostty;

impl Terminal for Ghostty {
    fn name(&self) -> &'static str {
        "ghostty"
    }

    fn new_screen_argv(
        &self,
        title: Option<&str>,
        dir: Option<&std::path::Path>,
        command: &[String],
    ) -> Vec<String> {
        ghostty_argv(title, dir, command)
    }

    fn new_tab_argv(&self, screen: &str, title: Option<&str>, command: &[String]) -> Vec<String> {
        ghostty_tab_argv(screen, title, command)
    }

    fn screen_env_var(&self) -> &'static str {
        "GHOSTTY_SURFACE_ID"
    }

    fn present_argv(&self, screen: &str) -> Option<Vec<String>> {
        let class = "com.mitchellh.ghostty";
        Some(vec![
            "gdbus".to_string(),
            "call".to_string(),
            "--session".to_string(),
            "--dest".to_string(),
            class.to_string(),
            "--object-path".to_string(),
            format!("/{}", class.replace('.', "/")),
            "--method".to_string(),
            "org.gtk.Actions.Activate".to_string(),
            "present-surface".to_string(),
            format!("[<uint64 {screen}>]"),
            "{}".to_string(),
        ])
    }

    fn terminfo(&self) -> Option<&'static str> {
        Some("xterm-ghostty")
    }
}

/// A ghostty screen id as reported by a session's environment: it becomes
/// an argument of a local `ghostty` command, so only plain tokens pass.
pub fn is_screen_id(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn ghostty_tab_argv(screen_id: &str, title: Option<&str>, command: &[String]) -> Vec<String> {
    let mut out = vec![
        "ghostty".to_string(),
        "+new-tab".to_string(),
        format!("--surface-id={screen_id}"),
    ];
    if let Some(title) = title {
        out.push(format!("--title={title}"));
    }
    out.push("-e".to_string());
    out.extend(command.iter().cloned());
    out
}

fn ghostty_argv(
    title: Option<&str>,
    dir: Option<&std::path::Path>,
    command: &[String],
) -> Vec<String> {
    let mut out = vec!["ghostty".to_string(), "+new-window".to_string()];
    if let Some(title) = title {
        out.push(format!("--title={title}"));
    }
    if let Some(dir) = dir {
        out.push(format!("--working-directory={}", dir.display()));
    }
    out.push("-e".to_string());
    out.extend(command.iter().cloned());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ghostty_argv_carries_title_and_command() {
        let title = "den:0123456789abcdef0123456789abcdef proj";
        let argv = ghostty_argv(
            Some(title),
            Some(std::path::Path::new("/home/panda/Git/github.com/den")),
            &["zmx".to_string(), "attach".to_string(), "n".to_string()],
        );
        assert_eq!(argv[0], "ghostty");
        assert_eq!(argv[1], "+new-window");
        assert_eq!(argv[2], format!("--title={title}"));
        assert_eq!(
            argv[3],
            "--working-directory=/home/panda/Git/github.com/den"
        );
        assert_eq!(argv[4], "-e");
        assert_eq!(argv[5], "zmx");
    }

    #[test]
    fn ghostty_argv_without_title_skips_the_flag() {
        let argv = ghostty_argv(None, None, &["x".to_string()]);
        assert!(!argv.iter().any(|a| a.starts_with("--title")));
    }

    #[test]
    fn ghostty_tab_argv_targets_screen() {
        let argv = ghostty_tab_argv("0x1", Some("t"), &["x".to_string()]);
        assert_eq!(argv[0], "ghostty");
        assert!(argv.contains(&"--surface-id=0x1".to_string()));
        assert!(argv.contains(&"--title=t".to_string()));
    }

    #[test]
    fn ghostty_tab_argv_without_title_skips_the_flag() {
        let argv = ghostty_tab_argv("0x1", None, &["x".to_string()]);
        assert!(!argv.iter().any(|a| a.starts_with("--title")));
    }

    #[test]
    fn ghostty_presents_a_screen_over_gdbus() {
        let argv = Ghostty.present_argv("0x1").unwrap();
        assert_eq!(argv[0], "gdbus");
        assert!(argv.contains(&"present-surface".to_string()));
        assert!(argv.contains(&"[<uint64 0x1>]".to_string()));
        assert_eq!(Ghostty.screen_env_var(), "GHOSTTY_SURFACE_ID");
        assert_eq!(Ghostty.terminfo(), Some("xterm-ghostty"));
    }

    #[test]
    fn screen_ids_are_plain_tokens() {
        assert!(is_screen_id("0x5581a3f0"));
        assert!(is_screen_id("abc-1_2.3"));
        for bad in ["", "a b", "x;y", "--title=x", "-x", "a\nb", &"a".repeat(65)] {
            assert!(!is_screen_id(bad), "{bad:?}");
        }
    }
}
