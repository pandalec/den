pub trait Notifier: Send + Sync {
    fn notify(&self, body: &str);
}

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
