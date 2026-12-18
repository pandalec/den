pub trait Notifier: Send + Sync {
    fn notify(&self, body: &str);
}

#[derive(Default)]
pub struct DesktopNotifier;

impl Notifier for DesktopNotifier {
    fn notify(&self, body: &str) {
        let spawned = std::process::Command::new("notify-send")
            .args(["-a", "den", "-i", "utilities-terminal", "den", "--", body])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match spawned {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(e) => tracing::debug!("no notification shown ({e}); is `notify-send` installed?"),
        }
    }
}
