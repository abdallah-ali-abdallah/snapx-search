use super::Bytes;
use std::{
    collections::HashMap,
    ffi::CStr,
    io,
    mem::{size_of, MaybeUninit},
};

#[repr(C)]
#[derive(Clone, Copy)]
struct Interface {
    name: [libc::c_char; libc::IFNAMSIZ],
    download: u64,
    upload: u64,
}

unsafe extern "C" {
    fn snapx_network_interfaces(output: *mut Interface, capacity: usize) -> isize;
}

pub(super) fn snapshot() -> io::Result<(HashMap<String, Bytes>, String)> {
    let mut boot = MaybeUninit::<libc::timeval>::zeroed();
    let mut size = size_of::<libc::timeval>();
    if unsafe {
        libc::sysctlbyname(
            c"kern.boottime".as_ptr(),
            boot.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if size != size_of::<libc::timeval>() {
        return Err(io::Error::other("Invalid boot identity"));
    }
    let boot = unsafe { boot.assume_init() };
    let mut capacity = 32;
    loop {
        let mut output = vec![
            Interface {
                name: [0; libc::IFNAMSIZ],
                download: 0,
                upload: 0
            };
            capacity
        ];
        let count = unsafe { snapx_network_interfaces(output.as_mut_ptr(), output.len()) };
        if count == -(libc::ENOBUFS as isize) && capacity < 4096 {
            capacity *= 2;
            continue;
        }
        if count < 0 {
            return Err(io::Error::from_raw_os_error((-count) as i32));
        }
        let mut interfaces = HashMap::new();
        for interface in output.into_iter().take(count as usize) {
            // The SDK shim zeroes and bounds every name to IFNAMSIZ.
            let name = unsafe { CStr::from_ptr(interface.name.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            interfaces.insert(
                name,
                Bytes {
                    down: interface.download,
                    up: interface.upload,
                },
            );
        }
        return Ok((interfaces, format!("{}:{}", boot.tv_sec, boot.tv_usec)));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires live macOS interface access"]
    fn native_snapshot_has_boot_identity_and_only_hardware_interfaces() {
        let (interfaces, boot) = super::snapshot().unwrap();
        assert!(!boot.is_empty());
        assert!(interfaces.keys().all(|name| !name.starts_with("lo")
            && !name.starts_with("utun")
            && !name.starts_with("bridge")));
    }
}
