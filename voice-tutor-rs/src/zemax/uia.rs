use anyhow::{anyhow, Result};

/// Pure-Rust COM IUIAutomation for locating OpticStudio UI elements and auto-rearming
/// "编程 → 交互扩展" without pywinauto or Python!
#[cfg(windows)]
mod win_uia {
    use super::*;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
        IUIAutomationSelectionItemPattern, TreeScope_Children, TreeScope_Descendants,
        UIA_InvokePatternId, UIA_SelectionItemPatternId, UIA_TabItemControlTypeId,
    };

    struct ComGuard;
    impl Drop for ComGuard {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    fn init_uia() -> Result<(ComGuard, IUIAutomation)> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            Ok((ComGuard, uia))
        }
    }

    fn find_opticstudio_window(uia: &IUIAutomation) -> Result<IUIAutomationElement> {
        unsafe {
            let root = uia.GetRootElement()?;
            let true_cond = uia.CreateTrueCondition()?;
            let children = root.FindAll(TreeScope_Children, &true_cond)?;
            let count = children.Length()?;
            for i in 0..count {
                if let Ok(el) = children.GetElement(i) {
                    if let Ok(name) = el.CurrentName() {
                        let s = name.to_string();
                        if s.contains("OpticStudio") {
                            return Ok(el);
                        }
                    }
                }
            }
            Err(anyhow!("找不到 OpticStudio 窗口:先打开 Zemax 再让我指路"))
        }
    }

    pub fn find_element(target: &str) -> Result<Option<(String, i32, i32)>> {
        let (_guard, uia) = init_uia()?;
        let win = find_opticstudio_window(&uia)?;
        unsafe {
            // Fast path: ask UIA directly for an exact Name match (milliseconds vs scanning whole tree!)
            use windows::core::VARIANT;
            use windows::Win32::UI::Accessibility::UIA_NamePropertyId;
            if let Ok(name_cond) = uia.CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(target)) {
                if let Ok(el) = win.FindFirst(TreeScope_Descendants, &name_cond) {
                    if let Ok(rect) = el.CurrentBoundingRectangle() {
                        if rect.right > rect.left && rect.bottom > rect.top {
                            let cx = (rect.left + rect.right) / 2;
                            let cy = (rect.top + rect.bottom) / 2;
                            return Ok(Some((target.to_string(), cx, cy)));
                        }
                    }
                }
            }

            let true_cond = uia.CreateTrueCondition()?;
            let all = win.FindAll(TreeScope_Descendants, &true_cond)?;
            let count = all.Length()?;
            let mut best: Option<(String, i32, i32)> = None;

            for i in 0..count {
                let Ok(el) = all.GetElement(i) else { continue };
                let Ok(name_bstr) = el.CurrentName() else { continue };
                let text = name_bstr.to_string();
                let trimmed = text.trim();
                if trimmed.is_empty() || !trimmed.contains(target) {
                    continue;
                }
                let Ok(rect) = el.CurrentBoundingRectangle() else { continue };
                if rect.right <= rect.left || rect.bottom <= rect.top {
                    continue;
                }
                let cx = (rect.left + rect.right) / 2;
                let cy = (rect.top + rect.bottom) / 2;
                let cand = (trimmed.to_string(), cx, cy);
                if trimmed == target {
                    return Ok(Some(cand));
                }
                if best
                    .as_ref()
                    .map(|b| cand.0.len() < b.0.len())
                    .unwrap_or(true)
                {
                    best = Some(cand);
                }
            }
            Ok(best)
        }
    }

    /// Click "编程" TabItem then invoke "交互扩展" button to auto-reopen Interactive Extension.
    pub fn rearm_extension() -> bool {
        let Ok((_guard, uia)) = init_uia() else {
            return false;
        };
        let Ok(win) = find_opticstudio_window(&uia) else {
            return false;
        };
        unsafe {
            let _ = win.SetFocus();
            let Ok(true_cond) = uia.CreateTrueCondition() else {
                return false;
            };
            // Step 1: Select "编程" (or "Programming") TabItem
            if let Ok(all) = win.FindAll(TreeScope_Descendants, &true_cond) {
                for i in 0..all.Length().unwrap_or(0) {
                    let Ok(el) = all.GetElement(i) else { continue };
                    let ct = el.CurrentControlType().unwrap_or_default();
                    if ct != UIA_TabItemControlTypeId {
                        continue;
                    }
                    let txt = el
                        .CurrentName()
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    let t = txt.trim();
                    if t == "编程" || t.eq_ignore_ascii_case("Programming") {
                        if let Ok(pat) = el
                            .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                                UIA_SelectionItemPatternId,
                            )
                        {
                            let _ = pat.Select();
                        }
                        break;
                    }
                }
            }

            std::thread::sleep(std::time::Duration::from_millis(200));

            // Step 2: Invoke "交互扩展" (or "Interactive Extension")
            if let Ok(all) = win.FindAll(TreeScope_Descendants, &true_cond) {
                for i in 0..all.Length().unwrap_or(0) {
                    let Ok(el) = all.GetElement(i) else { continue };
                    let txt = el
                        .CurrentName()
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    let t = txt.trim();
                    if t == "交互扩展" || t.eq_ignore_ascii_case("Interactive Extension") {
                        if let Ok(pat) =
                            el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                        {
                            if pat.Invoke().is_ok() {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        false
    }
}

#[cfg(windows)]
pub fn find_opticstudio_element(name: &str) -> Result<Option<(String, i32, i32)>> {
    win_uia::find_element(name)
}

#[cfg(not(windows))]
pub fn find_opticstudio_element(_name: &str) -> Result<Option<(String, i32, i32)>> {
    Err(anyhow!("UIA 仅支持 Windows"))
}

#[cfg(windows)]
pub fn rearm_extension() -> bool {
    win_uia::rearm_extension()
}

#[cfg(not(windows))]
pub fn rearm_extension() -> bool {
    false
}
