/// Shows a notification where the user is looking. The daemon does not draw
/// one itself: it hands the text to the desktop's notifier, which is what the
/// client screen has and the host does not.
pub trait Notifier: Send + Sync {
    fn notify(&self, body: &str);
}

/// `notify-send`, when the session has it. A notification is best effort: a
/// missing binary or a refused D-Bus call costs nothing but the toast.
#[derive(Default)]
pub struct DesktopNotifier;

impl Notifier for DesktopNotifier {
    fn notify(&self, body: &str) {
        if let Err(e) = std::process::Command::new("notify-send")
            .args(["-a", "den", "-i", "utilities-terminal", "den", body])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            tracing::debug!("no notification shown ({e}); is `notify-send` installed?");
        }
    }
}
