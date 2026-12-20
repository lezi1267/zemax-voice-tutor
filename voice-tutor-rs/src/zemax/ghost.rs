/// Pure-Rust native Win32 click-through transparent 60fps animated Ghost Pointer Overlay!
/// Replaces Tkinter `guide.py` with zero Tcl/Tk cross-thread crashes and buttery-smooth GDI double buffering.
pub fn guide_to(x: i32, y: i32, text: String, secs: f32) {
    #[cfg(windows)]
    {
        std::thread::Builder::new()
            .name("ghost-overlay".to_string())
            .spawn(move || {
                let _ = run_overlay_win32(x, y, &text, secs);
            })
            .ok();
    }
    #[cfg(not(windows))]
    {
        let _ = (x, y, text, secs);
    }
}

#[cfg(windows)]
fn run_overlay_win32(target_x: i32, target_y: i32, text: &str, secs: f32) -> anyhow::Result<()> {
    use std::time::Instant;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
        CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect,
        InvalidateRect, LineTo, MoveToEx, Polygon, RoundRect, SelectObject, SetBkMode,
        SetTextColor, DT_CENTER, DT_VCENTER, DT_WORDBREAK, FW_BOLD, HBRUSH, PAINTSTRUCT, PS_SOLID,
        SRCCOPY, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetSystemMetrics, GetWindowLongPtrW, KillTimer, PostQuitMessage, RegisterClassW,
        SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, ShowWindow, TranslateMessage,
        CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, LWA_COLORKEY, MSG, SM_CXVIRTUALSCREEN,
        SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOWNOACTIVATE, WM_DESTROY,
        WM_ERASEBKGND, WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };

    crate::zemax::win32_fix::set_dpi_aware();

    struct OverlayState {
        ox: i32,
        oy: i32,
        w: i32,
        h: i32,
        tx: i32,
        ty: i32,
        sx: f32,
        sy: f32,
        text_u16: Vec<u16>,
        start: Instant,
        duration: f32,
    }

    const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_TIMER => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const OverlayState;
                if !ptr.is_null() {
                    let st = &*ptr;
                    if st.start.elapsed().as_secs_f32() > 1.1 + st.duration {
                        let _ = KillTimer(hwnd, 1);
                        let _ = DestroyWindow(hwnd);
                        return LRESULT(0);
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const OverlayState;
                if !ptr.is_null() {
                    let st = &*ptr;
                    let elapsed = st.start.elapsed().as_secs_f32();
                    let t = (elapsed / 1.1).min(1.0);
                    let ease = 1.0 - (1.0 - t).powi(3);
                    let bob = (elapsed * 6.0).sin() * 4.0;

                    let lx = st.tx - st.ox;
                    let ly = st.ty - st.oy;
                    let cx = (st.sx + (lx as f32 - 52.0 - st.sx) * ease) as i32;
                    let cy = (st.sy + (ly as f32 - 52.0 - st.sy) * ease + bob) as i32;

                    // Double buffer offscreen to prevent any flicker
                    let mem_dc = CreateCompatibleDC(hdc);
                    let bmp = CreateCompatibleBitmap(hdc, st.w, st.h);
                    let old_bmp = SelectObject(mem_dc, bmp);

                    // Transparent color key = pure black RGB(0, 0, 0)
                    let bg_brush = CreateSolidBrush(rgb(0, 0, 0));
                    let full_rc = RECT {
                        left: 0,
                        top: 0,
                        right: st.w,
                        bottom: st.h,
                    };
                    FillRect(mem_dc, &full_rc, bg_brush);
                    let _ = DeleteObject(bg_brush);

                    // Draw Ghost body (#CFE8FF, edge #3A6EA5)
                    let body_brush = CreateSolidBrush(rgb(0xCF, 0xE8, 0xFF));
                    let body_pen = CreatePen(PS_SOLID, 3, rgb(0x3A, 0x6E, 0xA5));
                    let ob = SelectObject(mem_dc, body_brush);
                    let op = SelectObject(mem_dc, body_pen);
                    let _ = Ellipse(mem_dc, cx - 24, cy - 26, cx + 24, cy + 20);
                    let tail_pts = [
                        POINT { x: cx - 12, y: cy + 15 },
                        POINT { x: cx, y: cy + 34 },
                        POINT { x: cx + 12, y: cy + 15 },
                    ];
                    let _ = Polygon(mem_dc, &tail_pts);
                    SelectObject(mem_dc, ob);
                    SelectObject(mem_dc, op);
                    let _ = DeleteObject(body_brush);
                    let _ = DeleteObject(body_pen);

                    // Eyes (#22283B) & catchlights (#FFFFFF)
                    let eye_brush = CreateSolidBrush(rgb(0x22, 0x28, 0x3B));
                    let white_brush = CreateSolidBrush(rgb(0xFF, 0xFF, 0xFF));
                    let blush_brush = CreateSolidBrush(rgb(0xFF, 0xB3, 0xC1));
                    let null_pen = CreatePen(PS_SOLID, 1, rgb(0x22, 0x28, 0x3B));
                    let op2 = SelectObject(mem_dc, null_pen);
                    for ex in [cx - 10, cx + 6] {
                        let ob2 = SelectObject(mem_dc, eye_brush);
                        let _ = Ellipse(mem_dc, ex, cy - 12, ex + 8, cy - 2);
                        SelectObject(mem_dc, white_brush);
                        let _ = Ellipse(mem_dc, ex + 2, cy - 11, ex + 5, cy - 8);
                        SelectObject(mem_dc, ob2);
                    }
                    let blush_pen = CreatePen(PS_SOLID, 1, rgb(0xFF, 0xB3, 0xC1));
                    SelectObject(mem_dc, blush_pen);
                    let ob3 = SelectObject(mem_dc, blush_brush);
                    let _ = Ellipse(mem_dc, cx - 20, cy - 4, cx - 12, cy + 1);
                    let _ = Ellipse(mem_dc, cx + 9, cy - 4, cx + 17, cy + 1);
                    SelectObject(mem_dc, ob3);
                    SelectObject(mem_dc, op2);
                    let _ = DeleteObject(eye_brush);
                    let _ = DeleteObject(white_brush);
                    let _ = DeleteObject(blush_brush);
                    let _ = DeleteObject(null_pen);
                    let _ = DeleteObject(blush_pen);

                    // Arrived: draw red pointing arm, pulsing target ring, and yellow speech bubble!
                    if t >= 1.0 {
                        let red_pen = CreatePen(PS_SOLID, 4, rgb(0xFF, 0x3B, 0x30));
                        let hollow_brush = HBRUSH(std::ptr::null_mut());
                        let op_r = SelectObject(mem_dc, red_pen);
                        let _ = MoveToEx(mem_dc, cx + 18, cy - 6, None);
                        let _ = LineTo(mem_dc, lx - 6, ly - 6);

                        // Pulsing red ring (use transparent brush via black color key interior)
                        let key_brush = CreateSolidBrush(rgb(0, 0, 0));
                        let ob_r = SelectObject(mem_dc, key_brush);
                        let r = 18 + ((elapsed * 55.0) as i32 % 18);
                        let _ = Ellipse(mem_dc, lx - r, ly - r, lx + r, ly + r);
                        SelectObject(mem_dc, ob_r);
                        SelectObject(mem_dc, op_r);
                        let _ = DeleteObject(key_brush);
                        let _ = DeleteObject(red_pen);
                        let _ = hollow_brush;

                        // Speech bubble (#FFF9DB with #600000 border)
                        let bw = 270;
                        let bh = 58;
                        let bx = (lx - bw / 2).clamp(8, (st.w - bw - 8).max(8));
                        let by = if ly - 98 >= 8 { ly - 98 } else { ly + 32 };

                        let bub_brush = CreateSolidBrush(rgb(0xFF, 0xF9, 0xDB));
                        let bub_pen = CreatePen(PS_SOLID, 2, rgb(0x60, 0x00, 0x00));
                        let ob_b = SelectObject(mem_dc, bub_brush);
                        let op_b = SelectObject(mem_dc, bub_pen);
                        let _ = RoundRect(mem_dc, bx, by, bx + bw, by + bh, 12, 12);

                        let font = CreateFontW(
                            22,
                            0,
                            0,
                            0,
                            FW_BOLD.0 as i32,
                            0,
                            0,
                            0,
                            1,
                            0,
                            0,
                            5,
                            0,
                            w!("Microsoft YaHei"),
                        );
                        let of = SelectObject(mem_dc, font);
                        SetBkMode(mem_dc, TRANSPARENT);
                        SetTextColor(mem_dc, rgb(0x60, 0x00, 0x00));
                        let mut trc = RECT {
                            left: bx + 10,
                            top: by + 6,
                            right: bx + bw - 10,
                            bottom: by + bh - 6,
                        };
                        let mut tbuf = st.text_u16.clone();
                        DrawTextW(mem_dc, &mut tbuf, &mut trc, DT_CENTER | DT_VCENTER | DT_WORDBREAK);

                        SelectObject(mem_dc, of);
                        SelectObject(mem_dc, ob_b);
                        SelectObject(mem_dc, op_b);
                        let _ = DeleteObject(font);
                        let _ = DeleteObject(bub_brush);
                        let _ = DeleteObject(bub_pen);
                    }

                    let _ = BitBlt(hdc, 0, 0, st.w, st.h, mem_dc, 0, 0, SRCCOPY);
                    SelectObject(mem_dc, old_bmp);
                    let _ = DeleteObject(bmp);
                    let _ = DeleteDC(mem_dc);
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let class_name = w!("VoiceTutorGhostOverlay");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let ox = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let oy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1920);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1080);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            PCWSTR::null(),
            WS_POPUP,
            ox,
            oy,
            w,
            h,
            None,
            None,
            hinst,
            None,
        )?;

        let _ = SetLayeredWindowAttributes(hwnd, rgb(0, 0, 0), 0, LWA_COLORKEY);

        let sx = if (target_x - ox) > 320 { 70.0 } else { (w - 70) as f32 };
        let state = Box::new(OverlayState {
            ox,
            oy,
            w,
            h,
            tx: target_x,
            ty: target_y,
            sx,
            sy: 70.0,
            text_u16: text.encode_utf16().collect(),
            start: Instant::now(),
            duration: secs.max(2.0),
        });
        let raw_ptr = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_ptr as isize);

        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetTimer(hwnd, 1, 16, None); // ~60 fps smooth animation

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Cleanly reclaim OverlayState
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Box::from_raw(raw_ptr));
    }
    Ok(())
}
