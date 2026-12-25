//! Windows 系统集成：系统托盘、完成通知、任务栏进度与休眠。
//!
//! 全部通过 Win32 FFI 实现，不引入额外依赖；在非 Windows 平台退化为空操作。

#[cfg(target_os = "windows")]
mod imp {
    use std::{
        ffi::c_void,
        ptr,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicIsize, Ordering},
        },
        thread,
    };

    type Hwnd = *mut c_void;
    type Hinstance = *mut c_void;
    type Hicon = *mut c_void;
    type Hmenu = *mut c_void;
    type Lresult = isize;
    type Wparam = usize;
    type Lparam = isize;

    const WM_DESTROY: u32 = 0x0002;
    const WM_CLOSE: u32 = 0x0010;
    const WM_APP: u32 = 0x8000;
    const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
    const WM_TRAY_NOTIFY: u32 = WM_APP + 3;
    const WM_TRAY_ENABLE: u32 = WM_APP + 4;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_LBUTTONDBLCLK: u32 = 0x0203;
    const WM_RBUTTONUP: u32 = 0x0205;

    const NIM_ADD: u32 = 0;
    const NIM_MODIFY: u32 = 1;
    const NIM_DELETE: u32 = 2;
    const NIF_MESSAGE: u32 = 1;
    const NIF_ICON: u32 = 2;
    const NIF_TIP: u32 = 4;
    const NIF_INFO: u32 = 0x10;
    const NIIF_INFO: u32 = 0x1;

    const TPM_RETURNCMD: u32 = 0x0100;
    const TPM_RIGHTBUTTON: u32 = 0x0002;
    const MF_STRING: u32 = 0x0000;
    const MF_SEPARATOR: u32 = 0x0800;

    const IMAGE_ICON: u32 = 1;
    const LR_DEFAULTSIZE: u32 = 0x0040;
    const LR_SHARED: u32 = 0x8000;
    const IDI_APPLICATION: usize = 32512;

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;

    static SHOW_REQUESTED: AtomicBool = AtomicBool::new(false);
    static EXIT_REQUESTED: AtomicBool = AtomicBool::new(false);
    static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
    static TRAY_ENABLED: AtomicBool = AtomicBool::new(true);

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct NotifyIconDataW {
        cb_size: u32,
        hwnd: Hwnd,
        u_id: u32,
        u_flags: u32,
        u_callback_message: u32,
        h_icon: Hicon,
        sz_tip: [u16; 128],
        dw_state: u32,
        dw_state_mask: u32,
        sz_info: [u16; 256],
        u_timeout_or_version: u32,
        sz_info_title: [u16; 64],
        dw_info_flags: u32,
        guid_item: Guid,
        h_balloon_icon: Hicon,
    }

    #[repr(C)]
    struct WndClassW {
        style: u32,
        lpfn_wnd_proc: Option<unsafe extern "system" fn(Hwnd, u32, Wparam, Lparam) -> Lresult>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: Hinstance,
        h_icon: Hicon,
        h_cursor: *mut c_void,
        hbr_background: *mut c_void,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
    }

    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        w_param: Wparam,
        l_param: Lparam,
        time: u32,
        pt: Point,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Hinstance;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassW(class: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Hwnd,
            menu: Hmenu,
            instance: Hinstance,
            param: *mut c_void,
        ) -> Hwnd;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> Lresult;
        fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> Lresult;
        fn PostMessageW(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> i32;
        fn PostQuitMessage(code: i32);
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn LoadImageW(
            instance: Hinstance,
            name: *const u16,
            kind: u32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> Hicon;
        fn LoadIconW(instance: Hinstance, name: *const u16) -> Hicon;
        fn CreatePopupMenu() -> Hmenu;
        fn AppendMenuW(menu: Hmenu, flags: u32, id: usize, text: *const u16) -> i32;
        fn TrackPopupMenu(
            menu: Hmenu,
            flags: u32,
            x: i32,
            y: i32,
            reserved: i32,
            hwnd: Hwnd,
            rect: *const c_void,
        ) -> i32;
        fn DestroyMenu(menu: Hmenu) -> i32;
        fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        fn GetCursorPos(point: *mut Point) -> i32;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn Shell_NotifyIconW(message: u32, data: *const NotifyIconDataW) -> i32;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
        fn CoCreateInstance(
            clsid: *const Guid,
            outer: *mut c_void,
            cls_context: u32,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> i32;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn copy_wide(dst: &mut [u16], text: &str) {
        let encoded: Vec<u16> = text.encode_utf16().collect();
        let count = encoded.len().min(dst.len().saturating_sub(1));
        for (slot, ch) in dst.iter_mut().take(count).zip(encoded.iter()) {
            *slot = *ch;
        }
    }

    fn empty_notify_data(hwnd: Hwnd) -> NotifyIconDataW {
        NotifyIconDataW {
            cb_size: std::mem::size_of::<NotifyIconDataW>() as u32,
            hwnd,
            u_id: 1,
            u_flags: 0,
            u_callback_message: WM_TRAY_CALLBACK,
            h_icon: ptr::null_mut(),
            sz_tip: [0; 128],
            dw_state: 0,
            dw_state_mask: 0,
            sz_info: [0; 256],
            u_timeout_or_version: 0,
            sz_info_title: [0; 64],
            dw_info_flags: 0,
            guid_item: Guid {
                data1: 0,
                data2: 0,
                data3: 0,
                data4: [0; 8],
            },
            h_balloon_icon: ptr::null_mut(),
        }
    }

    fn tray_icon() -> Hicon {
        unsafe {
            let instance = GetModuleHandleW(ptr::null());
            let icon = LoadImageW(
                instance,
                1usize as *const u16,
                IMAGE_ICON,
                0,
                0,
                LR_DEFAULTSIZE | LR_SHARED,
            );
            if !icon.is_null() {
                icon
            } else {
                LoadIconW(ptr::null_mut(), IDI_APPLICATION as *const u16)
            }
        }
    }

    fn add_icon(hwnd: Hwnd) {
        let mut data = empty_notify_data(hwnd);
        data.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.h_icon = tray_icon();
        copy_wide(&mut data.sz_tip, "BT Wind · 纯下载");
        unsafe {
            if Shell_NotifyIconW(NIM_ADD, &data) == 0 {
                // 资源管理器尚未就绪时可能首次失败，重试一次。
                thread::sleep(std::time::Duration::from_millis(300));
                let _ = Shell_NotifyIconW(NIM_ADD, &data);
            }
        }
    }

    fn remove_icon(hwnd: Hwnd) {
        let data = empty_notify_data(hwnd);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        }
    }

    struct PendingNotification {
        title: String,
        body: String,
    }

    static NOTIFICATIONS: Mutex<Vec<PendingNotification>> = Mutex::new(Vec::new());

    fn show_balloon(hwnd: Hwnd, title: &str, body: &str) {
        let mut data = empty_notify_data(hwnd);
        data.u_flags = NIF_INFO;
        data.dw_info_flags = NIIF_INFO;
        data.u_timeout_or_version = 6000;
        copy_wide(&mut data.sz_info_title, title);
        copy_wide(&mut data.sz_info, body);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    fn show_menu(hwnd: Hwnd) {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let show = wide("显示主窗口");
            let exit = wide("退出 BT Wind");
            AppendMenuW(menu, MF_STRING, 1, show.as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
            AppendMenuW(menu, MF_STRING, 2, exit.as_ptr());
            let mut point = Point { x: 0, y: 0 };
            let _ = GetCursorPos(&mut point);
            SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                hwnd,
                ptr::null(),
            );
            DestroyMenu(menu);
            match cmd {
                1 => SHOW_REQUESTED.store(true, Ordering::SeqCst),
                2 => EXIT_REQUESTED.store(true, Ordering::SeqCst),
                _ => {}
            }
        }
    }

    #[allow(unsafe_op_in_unsafe_fn)]
    unsafe extern "system" fn wnd_proc(
        hwnd: Hwnd,
        msg: u32,
        wparam: Wparam,
        lparam: Lparam,
    ) -> Lresult {
        match msg {
            WM_TRAY_CALLBACK => {
                let event = (lparam as usize & 0xFFFF) as u32;
                match event {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        SHOW_REQUESTED.store(true, Ordering::SeqCst);
                    }
                    WM_RBUTTONUP => show_menu(hwnd),
                    _ => {}
                }
                0
            }
            WM_TRAY_NOTIFY => {
                let pending: Vec<PendingNotification> = {
                    let mut guard = NOTIFICATIONS.lock().unwrap_or_else(|e| e.into_inner());
                    std::mem::take(&mut *guard)
                };
                for item in pending {
                    show_balloon(hwnd, &item.title, &item.body);
                }
                0
            }
            WM_TRAY_ENABLE => {
                let enabled = wparam != 0;
                TRAY_ENABLED.store(enabled, Ordering::SeqCst);
                if enabled {
                    add_icon(hwnd);
                } else {
                    remove_icon(hwnd);
                }
                0
            }
            WM_CLOSE => {
                remove_icon(hwnd);
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                remove_icon(hwnd);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    pub struct TrayHandle {
        hwnd: Arc<AtomicIsize>,
    }

    impl TrayHandle {
        pub fn start(enabled: bool) -> Option<Self> {
            TRAY_ENABLED.store(enabled, Ordering::SeqCst);
            let hwnd_slot = Arc::new(AtomicIsize::new(0));
            let slot_for_thread = hwnd_slot.clone();
            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
            thread::Builder::new()
                .name("bt-wind-tray".to_string())
                .spawn(move || {
                    unsafe {
                        let instance = GetModuleHandleW(ptr::null());
                        let class_name = wide("BTWindTrayWindow");
                        let title = wide("BT Wind Tray");
                        let class = WndClassW {
                            style: 0,
                            lpfn_wnd_proc: Some(wnd_proc),
                            cb_cls_extra: 0,
                            cb_wnd_extra: 0,
                            h_instance: instance,
                            h_icon: ptr::null_mut(),
                            h_cursor: ptr::null_mut(),
                            hbr_background: ptr::null_mut(),
                            lpsz_menu_name: ptr::null(),
                            lpsz_class_name: class_name.as_ptr(),
                        };
                        let _ = RegisterClassW(&class);
                        let hwnd = CreateWindowExW(
                            0,
                            class_name.as_ptr(),
                            title.as_ptr(),
                            0,
                            0,
                            0,
                            0,
                            0,
                            ptr::null_mut(),
                            ptr::null_mut(),
                            instance,
                            ptr::null_mut(),
                        );
                        if hwnd.is_null() {
                            let _ = ready_tx.send(false);
                            return;
                        }
                        slot_for_thread.store(hwnd as isize, Ordering::SeqCst);
                        TRAY_HWND.store(hwnd as isize, Ordering::SeqCst);
                        if TRAY_ENABLED.load(Ordering::SeqCst) {
                            add_icon(hwnd);
                        }
                        let _ = ready_tx.send(true);
                        let mut msg = Msg {
                            hwnd: ptr::null_mut(),
                            message: 0,
                            w_param: 0,
                            l_param: 0,
                            time: 0,
                            pt: Point { x: 0, y: 0 },
                        };
                        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                        TRAY_HWND.store(0, Ordering::SeqCst);
                    }
                })
                .ok()?;
            match ready_rx.recv_timeout(std::time::Duration::from_secs(2)) {
                Ok(true) => Some(Self { hwnd: hwnd_slot }),
                _ => None,
            }
        }

        pub fn notify(&self, title: &str, body: &str) {
            if !TRAY_ENABLED.load(Ordering::SeqCst) {
                return;
            }
            {
                let mut guard = NOTIFICATIONS.lock().unwrap_or_else(|e| e.into_inner());
                guard.push(PendingNotification {
                    title: title.to_string(),
                    body: body.to_string(),
                });
            }
            let hwnd = self.hwnd.load(Ordering::SeqCst) as Hwnd;
            if !hwnd.is_null() {
                unsafe {
                    PostMessageW(hwnd, WM_TRAY_NOTIFY, 0, 0);
                }
            }
        }

        pub fn set_enabled(&self, enabled: bool) {
            TRAY_ENABLED.store(enabled, Ordering::SeqCst);
            let hwnd = self.hwnd.load(Ordering::SeqCst) as Hwnd;
            if !hwnd.is_null() {
                unsafe {
                    PostMessageW(hwnd, WM_TRAY_ENABLE, usize::from(enabled), 0);
                }
            }
        }
    }

    impl Drop for TrayHandle {
        fn drop(&mut self) {
            let hwnd = self.hwnd.load(Ordering::SeqCst) as Hwnd;
            if !hwnd.is_null() {
                unsafe {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
            }
        }
    }

    pub fn take_show_request() -> bool {
        SHOW_REQUESTED.swap(false, Ordering::SeqCst)
    }

    pub fn take_exit_request() -> bool {
        EXIT_REQUESTED.swap(false, Ordering::SeqCst)
    }

    // ── 任务栏进度（ITaskbarList3） ────────────────────────────────────────

    pub struct TaskbarProgress {
        list: *mut *const *const c_void,
        hwnd: Hwnd,
    }

    unsafe impl Send for TaskbarProgress {}

    impl TaskbarProgress {
        pub fn attach(hwnd_isize: isize) -> Option<Self> {
            if hwnd_isize == 0 {
                return None;
            }
            unsafe {
                let _ = CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED);
                let clsid = Guid {
                    data1: 0x56FD_F344,
                    data2: 0xFD6D,
                    data3: 0x11D0,
                    data4: [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90],
                };
                let iid = Guid {
                    data1: 0xEA1A_FB91,
                    data2: 0x9E28,
                    data3: 0x4B86,
                    data4: [0x90, 0xE9, 0x9E, 0x9F, 0x8A, 0x5E, 0xEF, 0xAF],
                };
                let mut list: *mut c_void = ptr::null_mut();
                let hr = CoCreateInstance(
                    &clsid,
                    ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &iid,
                    &mut list,
                );
                if hr < 0 || list.is_null() {
                    return None;
                }
                let list = list as *mut *const *const c_void;
                let hr_init: unsafe extern "system" fn(*mut *const *const c_void) -> i32 =
                    std::mem::transmute(*(*list).add(3));
                if hr_init(list) < 0 {
                    let release: unsafe extern "system" fn(*mut *const *const c_void) -> u32 =
                        std::mem::transmute(*(*list).add(2));
                    release(list);
                    return None;
                }
                Some(Self {
                    list,
                    hwnd: hwnd_isize as Hwnd,
                })
            }
        }

        pub fn set_state(&self, state: u32) {
            unsafe {
                let f: unsafe extern "system" fn(
                    *mut *const *const c_void,
                    Hwnd,
                    u32,
                ) -> i32 = std::mem::transmute(*(*self.list).add(10));
                let _ = f(self.list, self.hwnd, state);
            }
        }

        pub fn set_progress(&self, completed: u64, total: u64) {
            unsafe {
                let f: unsafe extern "system" fn(
                    *mut *const *const c_void,
                    Hwnd,
                    u64,
                    u64,
                ) -> i32 = std::mem::transmute(*(*self.list).add(9));
                let _ = f(self.list, self.hwnd, completed, total);
            }
        }
    }

    impl Drop for TaskbarProgress {
        fn drop(&mut self) {
            unsafe {
                let f: unsafe extern "system" fn(*mut *const *const c_void) -> u32 =
                    std::mem::transmute(*(*self.list).add(2));
                let _ = f(self.list);
            }
        }
    }

    pub const TASKBAR_NOPROGRESS: u32 = 0;
    pub const TASKBAR_INDETERMINATE: u32 = 1;
    pub const TASKBAR_NORMAL: u32 = 2;
    pub const TASKBAR_PAUSED: u32 = 8;

    pub fn suspend_system() -> bool {
        let status = std::process::Command::new("rundll32.exe")
            .args(["powrprof.dll,SetSuspendState", "0,1,0"])
            .spawn();
        status.is_ok()
    }

    pub fn shutdown_system(delay_secs: u32) -> bool {
        let status = std::process::Command::new("shutdown")
            .args(["/s", "/t", &delay_secs.to_string()])
            .spawn();
        status.is_ok()
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    pub struct TrayHandle;

    impl TrayHandle {
        pub fn start(_enabled: bool) -> Option<Self> {
            None
        }
        pub fn notify(&self, _title: &str, _body: &str) {}
        pub fn set_enabled(&self, _enabled: bool) {}
    }

    pub struct TaskbarProgress;

    impl TaskbarProgress {
        pub fn attach(_hwnd: isize) -> Option<Self> {
            None
        }
        pub fn set_state(&self, _state: u32) {}
        pub fn set_progress(&self, _completed: u64, _total: u64) {}
    }

    pub const TASKBAR_NOPROGRESS: u32 = 0;
    pub const TASKBAR_INDETERMINATE: u32 = 1;
    pub const TASKBAR_NORMAL: u32 = 2;
    pub const TASKBAR_PAUSED: u32 = 8;

    pub fn take_show_request() -> bool {
        false
    }
    pub fn take_exit_request() -> bool {
        false
    }
    pub fn suspend_system() -> bool {
        false
    }
    pub fn shutdown_system(_delay_secs: u32) -> bool {
        false
    }
}

pub use imp::{
    TASKBAR_INDETERMINATE, TASKBAR_NOPROGRESS, TASKBAR_NORMAL, TASKBAR_PAUSED, TaskbarProgress,
    TrayHandle, shutdown_system, suspend_system, take_exit_request, take_show_request,
};