use std::sync::{Arc, OnceLock};

pub trait Terminal: Send + Sync {
    fn name(&self) -> &'static str;

    fn new_screen_argv(
        &self,
        class: &str,
        title: Option<&str>,
        dir: Option<&std::path::Path>,
        command: &[String],
    ) -> Vec<String>;

    fn new_tab_argv(
        &self,
        class: &str,
        screen: &str,
        title: Option<&str>,
        command: &[String],
    ) -> Vec<String>;

    /// The env var a session inherits that identifies its tab; the value is
    /// validated with [`is_screen_id`] before it reaches any command line.
    fn screen_env_var(&self) -> &'static str;

    fn present_argv(&self, class: &str, screen: &str) -> Option<Vec<String>>;

    /// The bare primary process that owns the class's bus name; spawning it
    /// when the name is already owned hands off and exits.
    fn owner_argv(&self, class: &str) -> Option<Vec<String>>;

    fn name_owner_probe_argv(&self, class: &str) -> Option<Vec<String>>;

    fn quit_argv(&self, class: &str) -> Option<Vec<String>>;

    fn terminfo(&self) -> Option<&'static str>;
}

static CURRENT: OnceLock<Arc<dyn Terminal>> = OnceLock::new();

pub fn for_backend(backend: crate::config::TerminalBackend) -> Arc<dyn Terminal> {
    match backend {
        crate::config::TerminalBackend::Ghostty => Arc::new(Ghostty),
    }
}

pub fn init(backend: crate::config::TerminalBackend) {
    let _ = CURRENT.set(for_backend(backend));
}

pub fn current() -> &'static dyn Terminal {
    CURRENT.get().map(|t| t.as_ref()).unwrap_or(&Ghostty)
}

pub struct Ghostty;

impl Terminal for Ghostty {
    fn name(&self) -> &'static str {
        "ghostty"
    }

    fn new_screen_argv(
        &self,
        class: &str,
        title: Option<&str>,
        dir: Option<&std::path::Path>,
        command: &[String],
    ) -> Vec<String> {
        ghostty_argv(class, title, dir, command)
    }

    fn new_tab_argv(
        &self,
        class: &str,
        screen: &str,
        title: Option<&str>,
        command: &[String],
    ) -> Vec<String> {
        ghostty_tab_argv(class, screen, title, command)
    }

    fn screen_env_var(&self) -> &'static str {
        "GHOSTTY_SURFACE_ID"
    }

    fn present_argv(&self, class: &str, screen: &str) -> Option<Vec<String>> {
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

    fn owner_argv(&self, class: &str) -> Option<Vec<String>> {
        Some(vec![
            "ghostty".to_string(),
            "--gtk-single-instance=true".to_string(),
            format!("--class={class}"),
            "--initial-window=false".to_string(),
        ])
    }

    fn name_owner_probe_argv(&self, class: &str) -> Option<Vec<String>> {
        Some(vec![
            "gdbus".to_string(),
            "call".to_string(),
            "--session".to_string(),
            "--dest".to_string(),
            "org.freedesktop.DBus".to_string(),
            "--object-path".to_string(),
            "/org/freedesktop/DBus".to_string(),
            "--method".to_string(),
            "org.freedesktop.DBus.NameHasOwner".to_string(),
            class.to_string(),
        ])
    }

    fn quit_argv(&self, class: &str) -> Option<Vec<String>> {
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
            "quit".to_string(),
            "[]".to_string(),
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

fn ghostty_tab_argv(
    class: &str,
    screen_id: &str,
    title: Option<&str>,
    command: &[String],
) -> Vec<String> {
    let mut out = vec![
        "ghostty".to_string(),
        format!("--class={class}"),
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
    class: &str,
    title: Option<&str>,
    dir: Option<&std::path::Path>,
    command: &[String],
) -> Vec<String> {
    let mut out = vec![
        "ghostty".to_string(),
        format!("--class={class}"),
        "+new-window".to_string(),
    ];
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

    const CLASS: &str = "den.s0123456789ab";

    #[test]
    fn ghostty_argv_carries_class_title_and_command() {
        let argv = ghostty_argv(
            CLASS,
            Some("proj"),
            Some(std::path::Path::new("/home/panda/Git/github.com/den")),
            &["zmx".to_string(), "attach".to_string(), "n".to_string()],
        );
        assert_eq!(argv[0], "ghostty");
        assert_eq!(argv[1], format!("--class={CLASS}"));
        assert_eq!(argv[2], "+new-window");
        assert_eq!(argv[3], "--title=proj");
        assert_eq!(
            argv[4],
            "--working-directory=/home/panda/Git/github.com/den"
        );
        assert_eq!(argv[5], "-e");
        assert_eq!(argv[6], "zmx");
    }

    #[test]
    fn ghostty_argv_without_title_skips_the_flag() {
        let argv = ghostty_argv(CLASS, None, None, &["x".to_string()]);
        assert!(!argv.iter().any(|a| a.starts_with("--title")));
    }

    #[test]
    fn ghostty_tab_argv_targets_screen() {
        let argv = ghostty_tab_argv(CLASS, "0x1", Some("t"), &["x".to_string()]);
        assert_eq!(argv[0], "ghostty");
        assert_eq!(argv[1], format!("--class={CLASS}"));
        assert!(argv.contains(&"--surface-id=0x1".to_string()));
        assert!(argv.contains(&"--title=t".to_string()));
    }

    #[test]
    fn ghostty_tab_argv_without_title_skips_the_flag() {
        let argv = ghostty_tab_argv(CLASS, "0x1", None, &["x".to_string()]);
        assert!(!argv.iter().any(|a| a.starts_with("--title")));
    }

    #[test]
    fn ghostty_presents_a_screen_over_gdbus() {
        let argv = Ghostty.present_argv(CLASS, "0x1").unwrap();
        assert_eq!(argv[0], "gdbus");
        assert!(argv.contains(&"present-surface".to_string()));
        assert!(argv.contains(&"[<uint64 0x1>]".to_string()));
        assert!(argv.contains(&CLASS.to_string()));
        assert!(argv.contains(&"/den/s0123456789ab".to_string()));
        assert_eq!(Ghostty.screen_env_var(), "GHOSTTY_SURFACE_ID");
        assert_eq!(Ghostty.terminfo(), Some("xterm-ghostty"));
    }

    #[test]
    fn ghostty_owner_and_probe_argv_target_the_class() {
        let owner = Ghostty.owner_argv(CLASS).unwrap();
        assert_eq!(owner[0], "ghostty");
        assert!(owner.contains(&"--gtk-single-instance=true".to_string()));
        assert!(owner.contains(&format!("--class={CLASS}")));
        assert!(owner.contains(&"--initial-window=false".to_string()));
        let probe = Ghostty.name_owner_probe_argv(CLASS).unwrap();
        assert!(probe.contains(&"org.freedesktop.DBus.NameHasOwner".to_string()));
        assert!(probe.contains(&CLASS.to_string()));
        let quit = Ghostty.quit_argv(CLASS).unwrap();
        assert!(quit.contains(&"quit".to_string()));
        assert!(quit.contains(&CLASS.to_string()));
        assert_eq!(
            &quit[quit.len() - 3..],
            &["quit".to_string(), "[]".to_string(), "{}".to_string()],
            "a no-parameter action takes an empty array variant, not a dict"
        );
    }

    #[test]
    fn screen_ids_are_plain_tokens() {
        assert!(is_screen_id("0x5581a3f0"));
        assert!(is_screen_id("abc-1_2.3"));
        for bad in ["", "a b", "x;y", "--title=x", "-x", "a\nb", &"a".repeat(65)] {
            assert!(!is_screen_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn for_backend_returns_ghostty() {
        let terminal = for_backend(crate::config::TerminalBackend::Ghostty);
        assert_eq!(terminal.name(), "ghostty");
    }

    #[test]
    fn current_defaults_to_ghostty_without_init() {
        assert_eq!(current().name(), "ghostty");
    }
}
