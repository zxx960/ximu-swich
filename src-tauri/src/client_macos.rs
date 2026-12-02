use super::ClientKind;
use objc2::rc::{autoreleasepool, Retained};
use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_foundation::NSString;
use std::{
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

// The Codex-based desktop client reads ~/.codex, including when named ChatGPT.
// The classic ChatGPT app (com.openai.chat) uses a different configuration.
fn bundle_id(kind: ClientKind) -> &'static str {
    match kind {
        ClientKind::ChatGpt => "com.openai.codex",
        ClientKind::ClaudeDesktop => "com.anthropic.claudefordesktop",
    }
}

pub fn find_client(kind: ClientKind) -> Result<String, String> {
    autoreleasepool(|_| {
        let workspace = NSWorkspace::sharedWorkspace();
        let missing = match kind {
            ClientKind::ChatGpt => "未找到 Codex / ChatGPT 工作客户端，请先安装 macOS 版 Codex 客户端并打开一次。",
            ClientKind::ClaudeDesktop => "未找到已安装的 Claude 客户端，请先安装 macOS 版 Claude 并打开一次。",
        };
        let url = workspace
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle_id(kind)))
            .ok_or(missing)?;
        let path = url
            .path()
            .ok_or("无法读取 macOS 客户端安装位置。")?
            .to_string();
        let path = Path::new(&path)
            .canonicalize()
            .map_err(|_| "客户端安装位置不可用，请重新安装后重试。")?;
        if !path.join("Contents/Info.plist").is_file() {
            return Err("客户端安装不完整，请重新安装后重试。".to_owned());
        }
        Ok(path.to_string_lossy().into_owned())
    })
}

fn matches_bundle(candidate: &Path, selected: &Path) -> bool {
    candidate == selected || candidate.starts_with(selected.join("Contents"))
}

fn running_clients(selected: &Path) -> Vec<Retained<NSRunningApplication>> {
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter(|app| {
            app.bundleURL()
                .and_then(|url| url.path())
                .map(|path| {
                    let path = PathBuf::from(path.to_string());
                    matches_bundle(&path.canonicalize().unwrap_or(path), selected)
                })
                .unwrap_or(false)
        })
        .collect()
}

pub fn stop_client(kind: ClientKind, app_path: &str) -> Result<(), String> {
    autoreleasepool(|_| {
        let apps = running_clients(Path::new(app_path));
        // Native AppKit termination does not require Apple Events automation permission.
        for app in &apps {
            app.terminate();
        }
        let start = Instant::now();
        while apps.iter().any(|app| !app.isTerminated()) {
            if start.elapsed() >= Duration::from_secs(10) {
                let message = match kind {
                    ClientKind::ChatGpt => "客户端未能退出，请完全退出 ChatGPT / Codex 后重试。",
                    ClientKind::ClaudeDesktop => "客户端未能退出，请完全退出 Claude 后重试。",
                };
                return Err(message.to_owned());
            }
            if start.elapsed() >= Duration::from_secs(5) {
                for app in &apps {
                    if !app.isTerminated() {
                        app.forceTerminate();
                    }
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    })
}

pub fn launch_client(kind: ClientKind, app_path: String) -> Result<u32, String> {
    let open_error = match kind {
        ClientKind::ChatGpt => "无法启动客户端，请从「应用程序」手动打开 ChatGPT / Codex。",
        ClientKind::ClaudeDesktop => "无法启动 Claude 客户端，请从「应用程序」手动打开。",
    };
    let status = Command::new("/usr/bin/open")
        .arg("-a")
        .arg(&app_path)
        .status()
        .map_err(|_| open_error)?;
    if !status.success() {
        let failure = match kind {
            ClientKind::ChatGpt => "macOS 未能启动客户端，请从「应用程序」手动打开 ChatGPT / Codex。",
            ClientKind::ClaudeDesktop => "macOS 未能启动 Claude 客户端，请从「应用程序」手动打开。",
        };
        return Err(failure.to_owned());
    }
    autoreleasepool(|_| {
        let path = Path::new(&app_path);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            // Exclude nested helper apps: wait for the selected main app to launch.
            if let Some(app) = running_clients(path).into_iter().find(|app| {
                app.bundleIdentifier()
                    .is_some_and(|id| id.to_string() == bundle_id(kind))
                    && !app.isTerminated()
            }) {
                let pid = app.processIdentifier();
                if pid > 0 {
                    return Ok(pid as u32);
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
        let message = match kind {
            ClientKind::ChatGpt => "已请求打开客户端，但未检测到启动完成，请手动打开 ChatGPT / Codex 检查。",
            ClientKind::ClaudeDesktop => "已请求打开 Claude 客户端，但未检测到启动完成，请手动打开检查。",
        };
        Err(message.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_is_scoped_to_the_selected_app_bundle() {
        let selected = Path::new("/Applications/Codex.app");
        assert!(matches_bundle(selected, selected));
        assert!(matches_bundle(
            Path::new("/Applications/Codex.app/Contents/Frameworks/Helper.app"),
            selected
        ));
        assert!(!matches_bundle(
            Path::new("/Applications/Codex.app.old"),
            selected
        ));
        assert!(!matches_bundle(
            Path::new("/Applications/ChatGPT.app"),
            selected
        ));
        assert!(!matches_bundle(Path::new("/usr/local/bin/codex"), selected));
    }
}
