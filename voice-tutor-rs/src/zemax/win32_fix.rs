use parking_lot::Mutex;
use std::collections::HashSet;

static CACHED_MAIN_HWND: Mutex<Option<isize>> = Mutex::new(None);

#[cfg(windows)]
pub fn set_dpi_aware() {
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

#[cfg(not(windows))]
pub fn set_dpi_aware() {}

#[cfg(windows)]
pub fn opticstudio_pids() -> HashSet<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut pids = HashSet::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return pids;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if name.eq_ignore_ascii_case("OpticStudio.exe") {
                    pids.insert(entry.th32ProcessID);
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    pids
}

#[cfg(not(windows))]
pub fn opticstudio_pids() -> HashSet<u32> {
    HashSet::new()
}

pub fn is_opticstudio_running() -> bool {
    !opticstudio_pids().is_empty()
}

#[cfg(windows)]
#[derive(Debug, Clone)]
struct WinInfo {
    hwnd: isize,
    title: String,
    enabled: bool,
    topmost: bool,
    w: i32,
    h: i32,
}

#[cfg(windows)]
pub fn fix_extension_windows(force: bool) -> usize {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetSystemMetrics, GetWindowLongW, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindow,
        IsWindowVisible, SetWindowPos, GWL_EXSTYLE, HWND_NOTOPMOST, SM_CXSCREEN, SM_CYSCREEN,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_EX_TOPMOST,
    };

    unsafe {
        if !force {
            if let Some(h) = *CACHED_MAIN_HWND.lock() {
                let hwnd = HWND(h as *mut _);
                if IsWindow(hwnd).as_bool() && IsWindowEnabled(hwnd).as_bool() {
                    return 0;
                }
            }
        }

        let pids = opticstudio_pids();
        if pids.is_empty() {
            *CACHED_MAIN_HWND.lock() = None;
            return 0;
        }

        struct State {
            pids: HashSet<u32>,
            wins: Vec<WinInfo>,
        }
        let mut st = State {
            pids,
            wins: Vec::new(),
        };

        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let st = &mut *(lparam.0 as *mut State);
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if !st.pids.contains(&pid) {
                return BOOL(1);
            }
            let len = GetWindowTextLengthW(hwnd);
            let mut buf = vec![0u16; (len.max(0) as usize) + 2];
            let read = if len > 0 {
                GetWindowTextW(hwnd, &mut buf) as usize
            } else {
                0
            };
            let title = String::from_utf16_lossy(&buf[..read]);
            let enabled = IsWindowEnabled(hwnd).as_bool();
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            let topmost = (ex & WS_EX_TOPMOST.0) != 0;
            let mut rect = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rect);
            st.wins.push(WinInfo {
                hwnd: hwnd.0 as isize,
                title,
                enabled,
                topmost,
                w: rect.right - rect.left,
                h: rect.bottom - rect.top,
            });
            BOOL(1)
        }

        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut st as *mut State as isize));

        let dlg = st.wins.iter().find(|w| {
            (w.title.contains("交互")
                || w.title.contains("扩展")
                || w.title.contains("Interactive")
                || w.title.contains("Extension"))
                && !w.title.contains("OpticStudio 20")
        });
        let main = st
            .wins
            .iter()
            .filter(|w| {
                (w.title.contains("OpticStudio")
                    || w.title.contains("LENS")
                    || w.title.contains("Zemax"))
                    && w.w > 800
            })
            .max_by_key(|w| w.w);

        *CACHED_MAIN_HWND.lock() = main.map(|m| m.hwnd);
        if main.is_none() {
            return 0;
        }

        let dlg_hwnd = dlg.map(|d| d.hwnd);
        let mut unlocked = 0usize;
        for w in &st.wins {
            if !w.enabled && Some(w.hwnd) != dlg_hwnd {
                let _ = EnableWindow(HWND(w.hwnd as *mut _), BOOL(1));
                unlocked += 1;
            }
        }

        if let Some(d) = dlg {
            let hwnd = HWND(d.hwnd as *mut _);
            if d.topmost {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            let sw = GetSystemMetrics(SM_CXSCREEN);
            let sh = GetSystemMetrics(SM_CYSCREEN);
            let x = (sw - d.w - 20).max(0);
            let y = (sh - d.h - 60).max(0);
            let _ = SetWindowPos(
                hwnd,
                HWND(std::ptr::null_mut()),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        unlocked
    }
}

#[cfg(not(windows))]
pub fn fix_extension_windows(_force: bool) -> usize {
    0
}
