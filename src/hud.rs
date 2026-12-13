//! 只狼弹刀极简透明置顶 Direct2D / DirectWrite HUD：
//! 仅在持有本包余烬且游戏中开启 HUD 时显示，实时展示「剑势」层数与弹刀/忍杀戏剧飘字。

use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::write_bytes;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows_numerics::Vector2;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_END_CLOSED, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1CreateFactory, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory,
    IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    ClientToScreen, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    HDC, SelectObject,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, GWL_EXSTYLE, GetClientRect,
    GetForegroundWindow, GetWindowLongW, GetWindowThreadProcessId, HTTRANSPARENT, HWND_TOPMOST,
    IsIconic, IsWindow, IsWindowVisible, MA_NOACTIVATE, MSG, PM_REMOVE, PeekMessageW,
    RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WM_MOUSEACTIVATE,
    WM_NCHITTEST, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, w};

const TOAST_TTL_MS: u128 = 1600;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SekiroHudState {
    pub visible: bool,
    pub has_core: bool,
    pub has_rhapsody: bool,
    pub has_deathblow: bool,
    pub temp_trial: bool,
    pub native_hardtear: bool,
    pub momentum_stacks: u8,
    pub momentum_rem_tenths: u16,
    pub hook_active: bool,
}

#[derive(Debug, Clone)]
struct ToastEntry {
    text: String,
    color: [u8; 3],
    created_at: Instant,
}

static STATE: OnceLock<Mutex<SekiroHudState>> = OnceLock::new();
static TOAST: OnceLock<Mutex<Option<ToastEntry>>> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);

fn state_slot() -> &'static Mutex<SekiroHudState> {
    STATE.get_or_init(|| Mutex::new(SekiroHudState::default()))
}

fn toast_slot() -> &'static Mutex<Option<ToastEntry>> {
    TOAST.get_or_init(|| Mutex::new(None))
}

pub(crate) fn update(next: SekiroHudState) {
    if let Ok(mut slot) = state_slot().lock()
        && *slot != next
    {
        *slot = next;
    }
}

pub(crate) fn push_toast(text: impl Into<String>, color: [u8; 3]) {
    if let Ok(mut slot) = toast_slot().try_lock() {
        *slot = Some(ToastEntry {
            text: text.into(),
            color,
            created_at: Instant::now(),
        });
    }
}

pub(crate) fn start() {
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = thread::Builder::new()
        .name("sekiro-deflect-hud".into())
        .spawn(|| {
            let _ = catch_unwind(AssertUnwindSafe(run_loop));
        });
}

fn pt(x: f32, y: f32) -> Vector2 {
    Vector2::new(x, y)
}

fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: a.clamp(0.0, 1.0),
    }
}

fn game_window(exclude_hwnd: HWND) -> Option<HWND> {
    struct Search {
        exclude: usize,
        best_area: i64,
        best_hwnd: HWND,
    }
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> BOOL {
        let state = unsafe { &mut *(param.0 as *mut Search) };
        if hwnd.0 as usize == state.exclude {
            return TRUE;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == std::process::id()
            && unsafe { IsWindowVisible(hwnd) }.as_bool()
            && !unsafe { IsIconic(hwnd) }.as_bool()
        {
            let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            if (ex & (WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0)) != 0 {
                return TRUE;
            }
            let mut rect = RECT::default();
            if unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() {
                let area = i64::from(rect.right) * i64::from(rect.bottom);
                if area > state.best_area {
                    state.best_area = area;
                    state.best_hwnd = hwnd;
                }
            }
        }
        TRUE
    }
    const TRUE: BOOL = BOOL(1);
    let mut search = Search {
        exclude: exclude_hwnd.0 as usize,
        best_area: 0,
        best_hwnd: HWND::default(),
    };
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut search as *mut _ as isize));
    }
    (search.best_area > 0).then_some(search.best_hwnd)
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[derive(Clone)]
struct CachedFormats {
    scale_key: i32,
    status: IDWriteTextFormat,
    toast: IDWriteTextFormat,
}

struct Renderer {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    dc_rt: ID2D1DCRenderTarget,
    formats: Option<CachedFormats>,
}

impl Renderer {
    fn new() -> windows::core::Result<Self> {
        let d2d: ID2D1Factory = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: Default::default(),
        };
        let dc_rt = unsafe { d2d.CreateDCRenderTarget(&rt_props)? };
        Ok(Self {
            d2d,
            dwrite,
            dc_rt,
            formats: None,
        })
    }

    fn make_format(
        &self,
        size: f32,
        weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
        ellipsis: bool,
    ) -> windows::core::Result<IDWriteTextFormat> {
        let fmt = unsafe {
            self.dwrite.CreateTextFormat(
                w!("Microsoft YaHei UI"),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size.max(8.0),
                w!("zh-cn"),
            )?
        };
        unsafe {
            fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            if ellipsis {
                let sign = self.dwrite.CreateEllipsisTrimmingSign(&fmt)?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                fmt.SetTrimming(&trimming, Some(&sign))?;
            }
        }
        Ok(fmt)
    }

    fn get_formats(&mut self, s: f32) -> windows::core::Result<CachedFormats> {
        let scale_key = (s * 100.0).round() as i32;
        if let Some(cached) = &self.formats
            && cached.scale_key == scale_key
        {
            return Ok(cached.clone());
        }
        let next = CachedFormats {
            scale_key,
            status: self.make_format(14.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD, true)?,
            toast: self.make_format(15.5 * s, DWRITE_FONT_WEIGHT_BOLD, true)?,
        };
        self.formats = Some(next.clone());
        Ok(next)
    }

    fn layout(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        max_w: f32,
        max_h: f32,
    ) -> windows::core::Result<(IDWriteTextLayout, f32, f32)> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let layout = unsafe {
            self.dwrite
                .CreateTextLayout(&wide, fmt, max_w.max(1.0), max_h.max(1.0))?
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe { layout.GetMetrics(&mut metrics)? };
        Ok((layout, metrics.widthIncludingTrailingWhitespace, metrics.height))
    }

    fn brush(&self, color: D2D1_COLOR_F) -> windows::core::Result<ID2D1SolidColorBrush> {
        unsafe { self.dc_rt.CreateSolidColorBrush(&color, None) }
    }

    fn draw_text(
        &self,
        layout: &IDWriteTextLayout,
        x: f32,
        y: f32,
        fg: &ID2D1Brush,
        shadow: &ID2D1Brush,
        s: f32,
    ) {
        unsafe {
            self.dc_rt.DrawTextLayout(
                pt(x + 1.0 * s, y + 1.1 * s),
                layout,
                shadow,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
            self.dc_rt.DrawTextLayout(
                pt(x, y),
                layout,
                fg,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
    }

    fn draw_diamond(
        &self,
        cx: f32,
        cy: f32,
        rad: f32,
        brush: &ID2D1Brush,
    ) -> windows::core::Result<()> {
        let geom = unsafe { self.d2d.CreatePathGeometry()? };
        let sink = unsafe { geom.Open()? };
        let pts = [pt(cx + rad, cy), pt(cx, cy + rad), pt(cx - rad, cy)];
        unsafe {
            sink.BeginFigure(pt(cx, cy - rad), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLines(&pts);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            self.dc_rt.FillGeometry(&geom, brush, None);
        }
        Ok(())
    }

    fn render(
        &mut self,
        overlay_hwnd: HWND,
        snap: &SekiroHudState,
        toast: Option<&(String, [u8; 3], f32)>,
        dst_x: i32,
        dst_y: i32,
        width: i32,
        s: f32,
    ) -> windows::core::Result<()> {
        let fmts = self.get_formats(s)?;

        let mut status = if snap.has_core {
            if snap.temp_trial {
                String::from("苇名剑意 · 残卷试炼中")
            } else if snap.native_hardtear {
                String::from("苇名剑意 · 弹刀就绪")
            } else {
                String::from("苇名剑意 · 弹刀兜底")
            }
        } else {
            String::from("苇名剑谱")
        };

        if snap.has_rhapsody {
            if snap.momentum_stacks > 0 && snap.momentum_rem_tenths > 0 {
                let bonus = u16::from(snap.momentum_stacks) * 8;
                let secs = snap.momentum_rem_tenths / 10;
                let tenths = snap.momentum_rem_tenths % 10;
                status.push_str(&format!(
                    "  ·  剑势 ×{} (+{bonus}% · {secs}.{tenths}s)",
                    snap.momentum_stacks
                ));
            } else {
                status.push_str("  ·  交锋狂诗");
            }
        }
        if snap.has_deathblow {
            status.push_str("  ·  血樱息吹");
        }
        if snap.has_core && !snap.hook_active {
            status.push_str("  ·  安全模式");
        }

        let pill_h = 28.0 * s;
        let toast_h = if toast.is_some() { 28.0 * s } else { 0.0 };
        let bmp_w = width.max(64);
        let bmp_h = (pill_h + toast_h + 8.0 * s).ceil() as i32;

        let mem_dc: HDC = unsafe { CreateCompatibleDC(None) };
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: bmp_w,
                biHeight: -bmp_h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbitmap =
            unsafe { CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)? };
        let old_obj = unsafe { SelectObject(mem_dc, hbitmap.into()) };
        if !bits.is_null() {
            unsafe { write_bytes(bits, 0, (bmp_w * bmp_h * 4) as usize) };
        }

        let draw_res = (|| -> windows::core::Result<()> {
            let bind_rect = RECT {
                left: 0,
                top: 0,
                right: bmp_w,
                bottom: bmp_h,
            };
            unsafe {
                self.dc_rt.BindDC(mem_dc, &bind_rect)?;
                self.dc_rt.BeginDraw();
                self.dc_rt.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));
            }

            let (l_status, status_w, _) =
                self.layout(&status, &fmts.status, width as f32 - 34.0 * s, pill_h)?;
            let pill_w = (status_w + 32.0 * s).min(width as f32 - 4.0 * s);
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: rgba(18, 12, 11, 0.86),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: rgba(8, 6, 7, 0.92),
                },
            ];
            let bg_col = unsafe {
                self.dc_rt
                    .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?
            };
            let bg_brush = unsafe {
                self.dc_rt.CreateLinearGradientBrush(
                    &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                        startPoint: pt(0.0, 0.0),
                        endPoint: pt(0.0, pill_h),
                    },
                    None,
                    &bg_col,
                )?
            };
            let rect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: pill_w,
                    bottom: pill_h,
                },
                radiusX: 4.0 * s,
                radiusY: 4.0 * s,
            };
            let border = if snap.momentum_stacks > 0 {
                self.brush(rgba(232, 118, 84, 0.72))?
            } else {
                self.brush(rgba(196, 154, 88, 0.54))?
            };
            let gold = if snap.momentum_stacks > 0 {
                self.brush(rgba(255, 206, 120, 0.98))?
            } else {
                self.brush(rgba(232, 194, 118, 0.96))?
            };
            let shadow = self.brush(rgba(0, 0, 0, 0.90))?;

            unsafe {
                self.dc_rt.FillRoundedRectangle(&rect, &bg_brush);
                self.dc_rt.DrawRoundedRectangle(&rect, &border, 1.0 * s, None);
            }
            self.draw_diamond(12.0 * s, pill_h * 0.5, 3.2 * s, &gold)?;
            self.draw_text(&l_status, 22.0 * s, 0.5, &gold, &shadow, s);

            if let Some((msg, color, alpha)) = toast {
                let (l_toast, _, _) =
                    self.layout(msg, &fmts.toast, width as f32 - 8.0 * s, 26.0 * s)?;
                let fg = self.brush(rgba(color[0], color[1], color[2], *alpha))?;
                let sh = self.brush(rgba(0, 0, 0, 0.92 * *alpha))?;
                self.draw_text(&l_toast, 4.0 * s, pill_h + 4.0 * s, &fg, &sh, s);
            }

            unsafe { self.dc_rt.EndDraw(None, None) }
        })();

        if draw_res.is_ok() {
            let dst_pt = POINT { x: dst_x, y: dst_y };
            let src_pt = POINT { x: 0, y: 0 };
            let win_size = SIZE {
                cx: bmp_w,
                cy: bmp_h,
            };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            unsafe {
                let _ = UpdateLayeredWindow(
                    overlay_hwnd,
                    None,
                    Some(&dst_pt),
                    Some(&win_size),
                    Some(mem_dc),
                    Some(&src_pt),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                let _ = SetWindowPos(
                    overlay_hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }

        unsafe {
            SelectObject(mem_dc, old_obj);
            let _ = DeleteObject(hbitmap.into());
            let _ = DeleteDC(mem_dc);
        }
        draw_res
    }
}

fn current_toast() -> Option<(String, [u8; 3], f32)> {
    let mut guard = toast_slot().lock().ok()?;
    let entry = guard.as_ref()?;
    let elapsed_ms = entry.created_at.elapsed().as_millis();
    if elapsed_ms >= TOAST_TTL_MS {
        *guard = None;
        return None;
    }
    let e = elapsed_ms as f32 / 1000.0;
    let alpha = if e < 0.15 {
        (e / 0.15).clamp(0.05, 1.0)
    } else if e < 1.25 {
        1.0
    } else {
        ((1.6 - e) / 0.35).clamp(0.0, 1.0)
    };
    Some((entry.text.clone(), entry.color, alpha))
}

fn run_loop() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let mut renderer = match Renderer::new() {
        Ok(r) => r,
        Err(e) => {
            crate::emit_log(format!("hud_init_err={e:?}"));
            unsafe { CoUninitialize() };
            return;
        }
    };

    let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    let class_name = w!("ErdtreeSekiroDeflectHudOverlay");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(overlay_wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: class_name,
        ..Default::default()
    };
    unsafe { RegisterClassW(&wc) };

    let Ok(overlay_hwnd) = (unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!("Erdtree Sekiro Deflect HUD"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    }) else {
        unsafe { CoUninitialize() };
        return;
    };

    let mut game_hwnd = HWND::default();
    let mut last_snap: Option<SekiroHudState> = None;
    let mut last_toast: Option<String> = None;
    let mut last_geom: Option<(i32, i32, i32)> = None;
    let mut shown = false;

    loop {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, Some(overlay_hwnd), 0, 0, PM_REMOVE) }.as_bool() {}

        if game_hwnd.0.is_null() || !unsafe { IsWindow(Some(game_hwnd)) }.as_bool() {
            game_hwnd = game_window(overlay_hwnd).unwrap_or_default();
        }

        let snap = state_slot()
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();

        let fg = unsafe { GetForegroundWindow() };
        let mut fg_pid = 0u32;
        if !fg.0.is_null() {
            unsafe { GetWindowThreadProcessId(fg, Some(&mut fg_pid)) };
        }
        let is_fg = fg == game_hwnd || fg_pid == std::process::id();

        let can_show = !game_hwnd.0.is_null()
            && snap.visible
            && is_fg
            && !unsafe { IsIconic(game_hwnd) }.as_bool();

        let mut client_rect = RECT::default();
        let has_rect = can_show
            && unsafe { GetClientRect(game_hwnd, &mut client_rect) }.is_ok()
            && client_rect.right > 200
            && client_rect.bottom > 200;

        if !has_rect {
            if shown {
                unsafe {
                    let _ = ShowWindow(overlay_hwnd, SW_HIDE);
                }
                shown = false;
            }
            thread::sleep(Duration::from_millis(80));
            continue;
        }

        let client_h = client_rect.bottom;
        let s = (client_h as f32 / 1080.0).clamp(0.65, 1.8);
        let width = (520.0 * s).round() as i32;
        let mut origin = POINT { x: 0, y: 0 };
        unsafe {
            let _ = ClientToScreen(game_hwnd, &mut origin);
        }
        // Positioned cleanly below Gambler / Perfumer left HUD area (192*s + pill + toast)
        let dst_x = origin.x + (150.0 * s).round() as i32;
        let dst_y = origin.y + (252.0 * s).round() as i32;
        let geom = (dst_x, dst_y, width);

        let toast = current_toast();
        let toast_active = toast.is_some();
        let toast_text = toast.as_ref().map(|t| t.0.clone());

        if !shown
            || toast_active
            || last_snap.as_ref() != Some(&snap)
            || last_toast != toast_text
            || last_geom != Some(geom)
        {
            if renderer
                .render(overlay_hwnd, &snap, toast.as_ref(), dst_x, dst_y, width, s)
                .is_ok()
            {
                if !shown {
                    unsafe {
                        let _ = ShowWindow(overlay_hwnd, SW_SHOWNOACTIVATE);
                    }
                    shown = true;
                }
                last_snap = Some(snap);
                last_toast = toast_text;
                last_geom = Some(geom);
            }
        }

        thread::sleep(Duration::from_millis(if toast_active { 35 } else { 80 }));
    }

    #[allow(unreachable_code)]
    unsafe {
        let _ = DestroyWindow(overlay_hwnd);
        CoUninitialize();
    }
}
