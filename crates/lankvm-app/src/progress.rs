//! Small always-on-top progress window for long clipboard transfers.
//!
//! The tray balloon is easy to miss (and Focus Assist can suppress it), but a
//! multi-GB folder takes minutes. This window shows which folder is moving,
//! how many bytes have arrived, and changes to "ready to paste" when the
//! receiving clipboard has actually been updated.

use std::ptr::null;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, GetStockObject,
    InvalidateRect, SelectObject, SetBkMode, SetTextColor, DEFAULT_GUI_FONT, DT_END_ELLIPSIS,
    DT_SINGLELINE, DT_VCENTER, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::System::Diagnostics::Debug::Beep;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetSystemMetrics, KillTimer, PostMessageW, RegisterClassW,
    SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, HWND_TOPMOST, SM_CXSCREEN,
    SM_CYSCREEN, SPI_GETWORKAREA, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, WM_APP,
    WM_ERASEBKGND, WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const WIDTH: i32 = 430;
const HEIGHT: i32 = 112;
const WM_UPDATE: u32 = WM_APP + 20;
const TIMER_HIDE: usize = 2;
const HIDE_AFTER_MS: u32 = 9000;

static HWND: AtomicUsize = AtomicUsize::new(0);
static STATE: Mutex<Option<State>> = Mutex::new(None);

#[derive(Clone)]
struct State {
    title: String,
    detail: String,
    percent: u32,
    done: bool,
    failed: bool,
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | ((g as u32) << 8) | ((b as u32) << 16)
}

fn post() {
    let hwnd = HWND.load(Ordering::Relaxed) as HWND;
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, WM_UPDATE, 0, 0);
        }
    }
}

pub fn init(hinstance: HINSTANCE) {
    unsafe {
        let class = wide("LankvmProgressWindow");
        let mut window_class: WNDCLASSW = std::mem::zeroed();
        window_class.hInstance = hinstance;
        window_class.lpfnWndProc = Some(wndproc);
        window_class.lpszClassName = class.as_ptr();
        if RegisterClassW(&window_class) == 0 {
            return;
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class.as_ptr(),
            wide("LAN-KVM").as_ptr(),
            WS_POPUP,
            0,
            0,
            WIDTH,
            HEIGHT,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            null(),
        );
        if !hwnd.is_null() {
            HWND.store(hwnd as usize, Ordering::Relaxed);
        }
    }
}

/// Show the window (or refresh it) and set the initial progress.
pub fn show(title: &str, detail: &str) {
    set(State {
        title: title.to_string(),
        detail: detail.to_string(),
        percent: 0,
        done: false,
        failed: false,
    });
}

pub fn update(detail: &str, percent: u32) {
    {
        let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.as_mut() {
            state.detail = detail.to_string();
            state.percent = percent.min(100);
        }
    }
    post();
}

/// Finish successfully: keep the message visible for a few seconds so the user
/// sees that Paste is now safe.
pub fn done(title: &str, detail: &str) {
    set(State {
        title: title.to_string(),
        detail: detail.to_string(),
        percent: 100,
        done: true,
        failed: false,
    });
    unsafe {
        Beep(880, 140);
    }
}

pub fn fail(title: &str, detail: &str) {
    set(State {
        title: title.to_string(),
        detail: detail.to_string(),
        percent: 0,
        done: true,
        failed: true,
    });
    unsafe {
        Beep(320, 240);
    }
}

fn set(state: State) {
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(state);
    post();
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_UPDATE => {
            refresh(hwnd);
            0
        }
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_TIMER if wparam == TIMER_HIDE => {
            KillTimer(hwnd, TIMER_HIDE);
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

unsafe fn refresh(hwnd: HWND) {
    let (visible, done) = {
        let guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        (
            guard.is_some(),
            guard.as_ref().map(|state| state.done).unwrap_or(false),
        )
    };
    if !visible {
        KillTimer(hwnd, TIMER_HIDE);
        ShowWindow(hwnd, SW_HIDE);
        return;
    }

    let mut work: RECT = std::mem::zeroed();
    if SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        &mut work as *mut _ as *mut core::ffi::c_void,
        0,
    ) == 0
    {
        work.right = GetSystemMetrics(SM_CXSCREEN);
        work.bottom = GetSystemMetrics(SM_CYSCREEN);
    }
    let x = (work.right - WIDTH - 16).max(0);
    let y = (work.bottom - HEIGHT - 16).max(0);
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, WIDTH, HEIGHT, SWP_NOACTIVATE);
    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    InvalidateRect(hwnd, null(), 0);
    if done {
        SetTimer(hwnd, TIMER_HIDE, HIDE_AFTER_MS, None);
    } else {
        KillTimer(hwnd, TIMER_HIDE);
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut paint_struct: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut paint_struct);
    if hdc.is_null() {
        EndPaint(hwnd, &paint_struct);
        return;
    }

    let full = RECT {
        left: 0,
        top: 0,
        right: WIDTH,
        bottom: HEIGHT,
    };
    let background = CreateSolidBrush(rgb(32, 33, 36));
    FillRect(hdc, &full, background);
    DeleteObject(background);

    let state = STATE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(state) = state {
        let font = GetStockObject(DEFAULT_GUI_FONT);
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT as i32);

        SetTextColor(hdc, rgb(245, 245, 245));
        let mut title = wide(&state.title);
        let mut title_rect = RECT {
            left: 16,
            top: 10,
            right: WIDTH - 16,
            bottom: 40,
        };
        DrawTextW(
            hdc,
            title.as_mut_ptr(),
            -1,
            &mut title_rect,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );

        SetTextColor(hdc, rgb(190, 190, 190));
        let mut detail = wide(&state.detail);
        let mut detail_rect = RECT {
            left: 16,
            top: 42,
            right: WIDTH - 16,
            bottom: 68,
        };
        DrawTextW(
            hdc,
            detail.as_mut_ptr(),
            -1,
            &mut detail_rect,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );

        let bar = RECT {
            left: 16,
            top: 78,
            right: WIDTH - 16,
            bottom: 96,
        };
        let track = CreateSolidBrush(rgb(60, 64, 72));
        FillRect(hdc, &bar, track);
        DeleteObject(track);

        let fill_width = (bar.right - bar.left) * state.percent.min(100) as i32 / 100;
        if fill_width > 0 {
            let fill = RECT {
                left: bar.left,
                top: bar.top,
                right: bar.left + fill_width,
                bottom: bar.bottom,
            };
            let color = if state.failed {
                rgb(214, 74, 58)
            } else {
                rgb(46, 164, 79)
            };
            let brush = CreateSolidBrush(color);
            FillRect(hdc, &fill, brush);
            DeleteObject(brush);
        }

        SelectObject(hdc, old_font);
    }

    EndPaint(hwnd, &paint_struct);
}
