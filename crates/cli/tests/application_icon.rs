#![cfg(all(target_os = "windows", target_env = "msvc"))]

#[test]
fn manager_executable_contains_application_icon_group() {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ExtractIconExW(
            file: *const u16,
            index: i32,
            large: *mut *mut std::ffi::c_void,
            small: *mut *mut std::ffi::c_void,
            icon_count: u32,
        ) -> u32;
    }
    let path: Vec<u16> = std::ffi::OsStr::new(env!("CARGO_BIN_EXE_neon"))
        .encode_wide()
        .chain([0])
        .collect();
    // SAFETY: with index -1 and null buffers, ExtractIconExW returns the number
    // of icon groups in the executable without allocating any icon handles.
    let count = unsafe {
        ExtractIconExW(
            path.as_ptr(),
            -1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    assert!(
        count > 0 && count != u32::MAX,
        "manager has no application icon"
    );
}
