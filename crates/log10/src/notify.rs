//! Where `log10 serve`'s notifications go (design §3.6 `notify`): a toast on Windows, through
//! the PowerShell that ships with it (no dependency); nowhere on other systems yet. Title and
//! text travel in environment variables, never inside the script, so nothing a model wrote can
//! become code. `LOG10_NOTIFY=0` turns it off.

use log10_ext::notify::Sink;

pub(crate) struct Toast;

/// The script: reads `L10_TITLE` and `L10_BODY`, shows one toast.
#[cfg(windows)]
const SCRIPT: &str = "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null; \
$x = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
$n = $x.GetElementsByTagName('text'); \
$n.Item(0).AppendChild($x.CreateTextNode($env:L10_TITLE)) | Out-Null; \
$n.Item(1).AppendChild($x.CreateTextNode($env:L10_BODY)) | Out-Null; \
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe').Show([Windows.UI.Notifications.ToastNotification]::new($x))";

pub(crate) fn enabled() -> bool {
    std::env::var("LOG10_NOTIFY").map_or(true, |v| v.trim() != "0")
}

impl Sink for Toast {
    #[cfg(windows)]
    fn notify(&self, title: &str, body: &str) {
        std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                SCRIPT,
            ])
            .env("L10_TITLE", title)
            .env("L10_BODY", body)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok();
    }

    #[cfg(not(windows))]
    fn notify(&self, _: &str, _: &str) {}
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// The script is fixed text: what a card says is never part of it.
    #[test]
    fn the_script_takes_its_text_from_the_environment_only() {
        assert!(SCRIPT.contains("$env:L10_TITLE") && SCRIPT.contains("$env:L10_BODY"));
        assert!(!SCRIPT.contains("{0}") && !SCRIPT.contains("{title}"));
    }
}
