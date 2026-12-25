pub trait UrlOpener: Send + Sync {
    fn open(&self, url: &str);
}

#[derive(Default)]
pub struct DesktopOpener;

impl UrlOpener for DesktopOpener {
    fn open(&self, url: &str) {
        let spawned = std::process::Command::new("xdg-open")
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match spawned {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(e) => tracing::debug!("no link opened ({e}); is `xdg-open` installed?"),
        }
    }
}
