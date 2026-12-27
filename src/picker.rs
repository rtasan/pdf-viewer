//! Windowsの、フォルダを選ぶ画面。

use std::{
    ffi::{OsString, c_void},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr, slice,
    sync::mpsc::{self, Receiver},
    thread,
};

type Object = *mut c_void;
type GetOptions = unsafe extern "system" fn(Object, *mut u32) -> i32;
type SetOptions = unsafe extern "system" fn(Object, u32) -> i32;

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const FILE_OPEN_DIALOG: Guid = Guid(
    0xDC1C_5A9C,
    0xE88A,
    0x4DDE,
    [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7],
);
const I_FILE_OPEN_DIALOG: Guid = Guid(
    0xD57C_7288,
    0xD4AD,
    0x4768,
    [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60],
);

// 呼び出す関数の、表の中での番号。`shobjidl_core.h`で並んでいる順。
const RELEASE: usize = 2;
const SHOW: usize = 3;
const SET_OPTIONS: usize = 9;
const GET_OPTIONS: usize = 10;
const GET_RESULT: usize = 20;
const GET_DISPLAY_NAME: usize = 5;

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const c_void, model: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        class: *const Guid,
        outer: Object,
        context: u32,
        interface: *const Guid,
        object: *mut Object,
    ) -> i32;
    fn CoTaskMemFree(memory: *mut c_void);
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetActiveWindow() -> Object;
}

/// 選ぶ画面を出す。閉じたら、選んだフォルダを返す。やめたら`None`が届く。
///
/// 出している間も後ろのウィンドウを描けるように、別のスレッドで動かす。
pub fn pick(notify: impl Fn() + Send + 'static) -> Receiver<Option<PathBuf>> {
    let (sender, receiver) = mpsc::channel();
    if cfg!(test) {
        println!("フォルダを選ぶ画面");
        _ = sender.send(None);
        return receiver;
    }
    // ポインターのままでは、別のスレッドに渡せない。
    let owner = unsafe { GetActiveWindow() } as isize;
    thread::spawn(move || {
        const APARTMENT_THREADED: u32 = 0x2;
        let folder = unsafe {
            let ready = CoInitializeEx(ptr::null(), APARTMENT_THREADED) >= 0;
            let folder = ready.then(|| show(owner)).flatten();
            if ready {
                CoUninitialize();
            }
            folder
        };
        _ = sender.send(folder);
        notify();
    });
    receiver
}

/// COMのオブジェクトの、`index`番目の関数。
///
/// # Safety
/// `F`は、その関数の本当の形でなければならない。
unsafe fn method<F: Copy>(object: Object, index: usize) -> F {
    unsafe {
        let table = *object.cast::<*const *const c_void>();
        std::mem::transmute_copy(&*table.add(index))
    }
}

unsafe fn release(object: Object) {
    unsafe { method::<unsafe extern "system" fn(Object) -> u32>(object, RELEASE)(object) };
}

unsafe fn create() -> Option<Object> {
    const IN_PROCESS: u32 = 0x1;
    let (class, interface) = (&FILE_OPEN_DIALOG, &I_FILE_OPEN_DIALOG);
    let (outer, mut dialog) = (ptr::null_mut(), ptr::null_mut());
    let created = unsafe { CoCreateInstance(class, outer, IN_PROCESS, interface, &mut dialog) };
    (created >= 0).then_some(dialog)
}

unsafe fn show(owner: isize) -> Option<PathBuf> {
    const PICK_FOLDERS: u32 = 0x20;
    const FORCE_FILE_SYSTEM: u32 = 0x40;
    type Show = unsafe extern "system" fn(Object, isize) -> i32;
    type GetResult = unsafe extern "system" fn(Object, *mut Object) -> i32;
    unsafe {
        let dialog = create()?;
        let mut options = 0;
        method::<GetOptions>(dialog, GET_OPTIONS)(dialog, &mut options);
        let options = options | PICK_FOLDERS | FORCE_FILE_SYSTEM;
        let mut item = ptr::null_mut();
        let chosen = method::<SetOptions>(dialog, SET_OPTIONS)(dialog, options) >= 0
            && method::<Show>(dialog, SHOW)(dialog, owner) >= 0
            && method::<GetResult>(dialog, GET_RESULT)(dialog, &mut item) >= 0;
        let folder = chosen.then(|| place(item)).flatten();
        if chosen {
            release(item);
        }
        release(dialog);
        folder
    }
}

/// 選ばれたものの場所。
unsafe fn place(item: Object) -> Option<PathBuf> {
    const FILE_SYSTEM_PATH: u32 = 0x8005_8000;
    type GetDisplayName = unsafe extern "system" fn(Object, u32, *mut *mut u16) -> i32;
    unsafe {
        let mut text: *mut u16 = ptr::null_mut();
        let get = method::<GetDisplayName>(item, GET_DISPLAY_NAME);
        if get(item, FILE_SYSTEM_PATH, &mut text) < 0 || text.is_null() {
            return None;
        }
        let length = (0..).take_while(|index| *text.add(*index) != 0).count();
        let folder = OsString::from_wide(slice::from_raw_parts(text, length));
        CoTaskMemFree(text.cast());
        Some(folder.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHCreateItemFromParsingName(
            path: *const u16,
            context: Object,
            interface: *const Guid,
            item: *mut Object,
        ) -> i32;
    }

    const I_SHELL_ITEM: Guid = Guid(
        0x4382_6D1E,
        0xE718,
        0x42EE,
        [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE],
    );

    /// 画面は出さずに、番号の合っていることを確かめる。
    #[test]
    fn 選ぶ画面を用意し選んだ場所を読める() {
        let folder = std::env::temp_dir().canonicalize().unwrap();
        let folder = PathBuf::from(folder.to_str().unwrap().trim_start_matches(r"\\?\"));
        let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
        unsafe {
            assert!(CoInitializeEx(ptr::null(), 0x2) >= 0);
            let dialog = create().expect("作れる");
            let mut options = 0;
            assert!(method::<SetOptions>(dialog, SET_OPTIONS)(dialog, 0x60) >= 0);
            assert!(method::<GetOptions>(dialog, GET_OPTIONS)(dialog, &mut options) >= 0);
            assert_eq!(options & 0x60, 0x60);
            release(dialog);

            let mut item = ptr::null_mut();
            let context = ptr::null_mut();
            let made =
                SHCreateItemFromParsingName(path.as_ptr(), context, &I_SHELL_ITEM, &mut item);
            assert!(made >= 0);
            assert_eq!(place(item), Some(folder));
            release(item);
            CoUninitialize();
        }
    }
}
