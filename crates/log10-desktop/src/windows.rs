//! Windows desktop helper (`log10 --role desktop`, X3): enumerates visible windows by
//! executable path, verifies the foreground window before injecting any input, and supports a
//! global stop key (Pause / Ctrl+Shift+Esc).

use crate::{Helper, check_policy, is_control, is_read_only_app};
use futures_util::future::LocalBoxFuture;
use serde_json::{Value, json};
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VIRTUAL_KEY, VK_BACK, VK_CONTROL,
    VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_MENU, VK_PAUSE, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetSystemMetrics, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible, SM_CXSCREEN, SM_CYSCREEN,
};
use windows::core::BOOL;

#[derive(Debug, Clone)]
pub struct WinInfo {
    pub pid: u32,
    pub exe: String,
    pub title: String,
}

fn process_exe(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    // SAFETY: Win32 handle opened with limited query rights and closed immediately.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        drop(windows::Win32::Foundation::CloseHandle(h));
        ok.then(|| buf.get(..len as usize).map(String::from_utf16_lossy))
            .flatten()
    }
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: valid HWND and writable buffer of `buf.len()`.
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n <= 0 {
        String::new()
    } else {
        buf.get(..n as usize)
            .map(String::from_utf16_lossy)
            .unwrap_or_default()
    }
}

fn info_of(hwnd: HWND) -> Option<WinInfo> {
    let mut pid = 0u32;
    // SAFETY: valid HWND and out pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let exe = process_exe(pid)?;
    let title = window_title(hwnd);
    Some(WinInfo { pid, exe, title })
}

pub fn list_windows() -> Vec<WinInfo> {
    let mut out: Vec<WinInfo> = Vec::new();
    // SAFETY: `lparam` points to `out` for the synchronous duration of `EnumWindows`.
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is `&mut Vec<WinInfo>` from `list_windows`.
        unsafe {
            if IsWindowVisible(hwnd).as_bool()
                && let Some(info) = info_of(hwnd)
                && !info.title.is_empty()
            {
                let vec = &mut *(lparam.0 as *mut Vec<WinInfo>);
                vec.push(info);
            }
        }
        BOOL(1)
    }
    // SAFETY: `EnumWindows` invokes `cb` synchronously before returning.
    unsafe {
        drop(EnumWindows(Some(cb), LPARAM(&raw mut out as isize)));
    }
    out
}

pub fn foreground_info() -> Option<WinInfo> {
    // SAFETY: returns current foreground HWND or null.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    info_of(hwnd)
}

fn stop_key_pressed() -> bool {
    // SAFETY: queries async key state of Pause key.
    unsafe { (GetAsyncKeyState(i32::from(VK_PAUSE.0)) as u16 & 0x8000) != 0 }
}

fn matches_app(exe: &str, app: &str) -> bool {
    let base = exe.rsplit(['/', '\\']).next().unwrap_or(exe);
    base.eq_ignore_ascii_case(app) || exe.eq_ignore_ascii_case(app)
}

fn vk_of(name: &str) -> Option<VIRTUAL_KEY> {
    match name.to_ascii_lowercase().as_str() {
        "enter" | "return" => Some(VK_RETURN),
        "tab" => Some(VK_TAB),
        "esc" | "escape" => Some(VK_ESCAPE),
        "space" => Some(VK_SPACE),
        "backspace" => Some(VK_BACK),
        "delete" | "del" => Some(VK_DELETE),
        "home" => Some(VK_HOME),
        "end" => Some(VK_END),
        "left" => Some(VK_LEFT),
        "right" => Some(VK_RIGHT),
        "up" => Some(VK_UP),
        "down" => Some(VK_DOWN),
        "ctrl" | "control" => Some(VK_CONTROL),
        "shift" => Some(VK_SHIFT),
        "alt" => Some(VK_MENU),
        s if s.len() == 1 => s
            .as_bytes()
            .first()
            .map(|b| VIRTUAL_KEY(u16::from(b.to_ascii_uppercase()))),
        _ => None,
    }
}

fn send_inputs(inputs: &[INPUT]) -> Result<(), String> {
    // SAFETY: `inputs` is a valid slice of Win32 `INPUT` structs.
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err("SendInput did not deliver all events".into());
    }
    Ok(())
}

pub fn execute_local(args: &Value) -> Result<Value, String> {
    if stop_key_pressed() {
        return Err("stopped by global stop key (Pause)".into());
    }
    check_policy(args)?;
    let op = args.get("do").and_then(Value::as_str).unwrap_or("apps");
    if op == "apps" {
        let wins = list_windows();
        let lines: Vec<String> = wins
            .iter()
            .map(|w| format!("{} (pid {}): {}", w.exe, w.pid, w.title))
            .collect();
        return Ok(json!({ "text": lines.join("\n") }));
    }
    if !is_control(op) {
        let app = args.get("app").and_then(Value::as_str).unwrap_or("");
        let wins = list_windows();
        let matched: Vec<String> = wins
            .into_iter()
            .filter(|w| app.is_empty() || matches_app(&w.exe, app))
            .map(|w| format!("[{}] {}", w.exe, w.title))
            .collect();
        return Ok(json!({ "text": matched.join("\n") }));
    }
    let app = args
        .get("app")
        .and_then(Value::as_str)
        .ok_or("missing `app`")?;
    let fg = foreground_info().ok_or("no foreground window")?;
    if is_read_only_app(&fg.exe) || !matches_app(&fg.exe, app) {
        return Err(format!(
            "foreground window `{}` does not match allowed app `{app}`",
            fg.exe
        ));
    }
    match op {
        "click" => {
            let x = args.get("x").and_then(Value::as_i64).ok_or("missing `x`")?;
            let y = args.get("y").and_then(Value::as_i64).ok_or("missing `y`")?;
            // Verify click coordinates fall inside the verified foreground window.
            // SAFETY: `GetForegroundWindow` returns an HWND and `GetWindowRect` writes to `rect`.
            let rect = unsafe {
                let hwnd = GetForegroundWindow();
                let mut rect = RECT::default();
                if hwnd.0.is_null() || GetWindowRect(hwnd, &mut rect).is_err() {
                    return Err("could not read foreground window bounds".into());
                }
                rect
            };
            if x < i64::from(rect.left)
                || x >= i64::from(rect.right)
                || y < i64::from(rect.top)
                || y >= i64::from(rect.bottom)
            {
                return Err(format!(
                    "click ({x}, {y}) is outside foreground window `{}` bounds ({}, {})..({}, {})",
                    fg.exe, rect.left, rect.top, rect.right, rect.bottom
                ));
            }
            // SAFETY: queries primary screen dimensions.
            let (sw, sh) = unsafe {
                (
                    i64::from(GetSystemMetrics(SM_CXSCREEN).max(1)),
                    i64::from(GetSystemMetrics(SM_CYSCREEN).max(1)),
                )
            };
            let dx = (x.saturating_mul(65535) / sw).clamp(0, 65535) as i32;
            let dy = (y.saturating_mul(65535) / sh).clamp(0, 65535) as i32;
            let mk = |flags| INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx,
                        dy,
                        mouseData: 0,
                        dwFlags: flags | MOUSEEVENTF_ABSOLUTE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            send_inputs(&[
                mk(MOUSEEVENTF_MOVE),
                mk(MOUSEEVENTF_LEFTDOWN),
                mk(MOUSEEVENTF_LEFTUP),
            ])?;
            Ok(json!({ "text": format!("clicked ({x}, {y}) in {}", fg.exe) }))
        }
        "scroll" => {
            let dy = args.get("dy").and_then(Value::as_i64).unwrap_or(-120) as i32;
            let inp = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: dy as u32,
                        dwFlags: MOUSEEVENTF_WHEEL,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            send_inputs(&[inp])?;
            Ok(json!({ "text": format!("scrolled {dy} in {}", fg.exe) }))
        }
        "type" => {
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .ok_or("missing `text`")?;
            let mut inputs = Vec::with_capacity(text.len() * 2);
            for u in text.encode_utf16() {
                inputs.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: u,
                            dwFlags: KEYEVENTF_UNICODE,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                });
                inputs.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: u,
                            dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                });
            }
            send_inputs(&inputs)?;
            Ok(json!({ "text": format!("typed {} chars in {}", text.chars().count(), fg.exe) }))
        }
        "key" => {
            let combo = args
                .get("key")
                .and_then(Value::as_str)
                .ok_or("missing `key`")?;
            let vks: Vec<VIRTUAL_KEY> = combo
                .split('+')
                .map(|p| vk_of(p.trim()).ok_or_else(|| format!("unknown key `{p}`")))
                .collect::<Result<_, _>>()?;
            let mut inputs = Vec::new();
            for &vk in &vks {
                inputs.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: vk,
                            wScan: 0,
                            dwFlags: Default::default(),
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                });
            }
            for &vk in vks.iter().rev() {
                inputs.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: vk,
                            wScan: 0,
                            dwFlags: KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                });
            }
            send_inputs(&inputs)?;
            Ok(json!({ "text": format!("pressed {combo} in {}", fg.exe) }))
        }
        _ => Err(format!("unsupported op `{op}`")),
    }
}

/// Runs the JSONL helper protocol on stdin/stdout (`log10 --role desktop`).
pub async fn serve_stdio() -> std::io::Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        if stop_key_pressed() {
            break;
        }
        let resp = match serde_json::from_str::<Value>(&line) {
            Ok(v) => match execute_local(&v) {
                Ok(r) => json!({ "ok": true, "result": r }),
                Err(e) => json!({ "ok": false, "error": e }),
            },
            Err(e) => json!({ "ok": false, "error": e.to_string() }),
        };
        let mut s = serde_json::to_string(&resp).unwrap_or_default();
        s.push('\n');
        out.write_all(s.as_bytes()).await?;
        out.flush().await?;
    }
    Ok(())
}

/// Launches `log10 --role desktop` as a helper subprocess.
pub struct ProcessHelper {
    pub exe: PathBuf,
}

impl Helper for ProcessHelper {
    fn call<'a>(&'a self, args: &'a Value) -> LocalBoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let mut child = tokio::process::Command::new(&self.exe)
                .args(["--role", "desktop"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .map_err(|e| format!("spawn desktop helper: {e}"))?;
            let mut stdin = child.stdin.take().ok_or("no stdin")?;
            let stdout = child.stdout.take().ok_or("no stdout")?;
            let mut line = serde_json::to_string(args).map_err(|e| e.to_string())?;
            line.push('\n');
            stdin
                .write_all(line.as_bytes())
                .await
                .map_err(|e| e.to_string())?;
            drop(stdin);
            let mut lines = BufReader::new(stdout).lines();
            let first = lines
                .next_line()
                .await
                .map_err(|e| e.to_string())?
                .ok_or("desktop helper closed without reply")?;
            drop(child.wait().await);
            let v: Value = serde_json::from_str(&first).map_err(|e| e.to_string())?;
            if v.get("ok").and_then(Value::as_bool) == Some(true) {
                Ok(v.get("result").cloned().unwrap_or(Value::Null))
            } else {
                Err(v
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("desktop helper failed")
                    .to_owned())
            }
        })
    }
}
