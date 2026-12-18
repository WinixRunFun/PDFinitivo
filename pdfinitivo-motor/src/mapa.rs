//! Fichero mapeado en memoria, sin dependencias: FFI directa a Win32 o a mmap de POSIX.
//! El sistema trae las páginas bajo demanda: abrir un PDF de 4 GB no lee 4 GB.

use std::fs::File;
use std::io;
use std::ops::Deref;
use std::path::Path;

pub struct Mapa {
    ptr: *const u8,
    len: usize,
    #[cfg(windows)]
    vista: *mut core::ffi::c_void,
    _f: Option<File>,
    respaldo: Vec<u8>,
}

unsafe impl Send for Mapa {}
unsafe impl Sync for Mapa {}

impl Mapa {
    pub fn desde_vec(v: Vec<u8>) -> Mapa {
        Mapa {
            ptr: v.as_ptr(),
            len: v.len(),
            #[cfg(windows)]
            vista: core::ptr::null_mut(),
            _f: None,
            respaldo: v,
        }
    }

    pub fn abrir(ruta: &Path) -> io::Result<Mapa> {
        let f = File::open(ruta)?;
        let len = f.metadata()?.len() as usize;
        if len == 0 {
            return Ok(Mapa::desde_vec(Vec::new()));
        }
        sys::mapear(f, len)
    }
}

impl Deref for Mapa {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        if self.len == 0 {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

#[cfg(windows)]
mod sys {
    use super::*;
    use core::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    const PAGE_READONLY: u32 = 0x02;
    const FILE_MAP_READ: u32 = 0x04;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileMappingW(h: *mut c_void, attr: *mut c_void, protect: u32, hi: u32, lo: u32, name: *const u16) -> *mut c_void;
        fn MapViewOfFile(h: *mut c_void, access: u32, hi: u32, lo: u32, bytes: usize) -> *mut c_void;
        fn UnmapViewOfFile(base: *const c_void) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
    }

    pub fn mapear(f: File, len: usize) -> io::Result<Mapa> {
        unsafe {
            let h = CreateFileMappingW(f.as_raw_handle() as *mut c_void, core::ptr::null_mut(), PAGE_READONLY, 0, 0, core::ptr::null());
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            let p = MapViewOfFile(h, FILE_MAP_READ, 0, 0, 0);
            CloseHandle(h);
            if p.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Mapa { ptr: p as *const u8, len, vista: p, _f: Some(f), respaldo: Vec::new() })
        }
    }

    impl Drop for Mapa {
        fn drop(&mut self) {
            if !self.vista.is_null() {
                unsafe { UnmapViewOfFile(self.vista) };
            }
        }
    }
}

#[cfg(unix)]
mod sys {
    use super::*;
    use core::ffi::c_void;
    use std::os::unix::io::AsRawFd;

    const PROT_READ: i32 = 1;
    #[cfg(target_os = "linux")]
    const MAP_PRIVATE: i32 = 2;
    #[cfg(not(target_os = "linux"))]
    const MAP_PRIVATE: i32 = 2;
    const MADV_WILLNEED: i32 = 3;

    extern "C" {
        fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
        fn madvise(addr: *mut c_void, len: usize, advice: i32) -> i32;
    }

    pub fn mapear(f: File, len: usize) -> io::Result<Mapa> {
        unsafe {
            let p = mmap(core::ptr::null_mut(), len, PROT_READ, MAP_PRIVATE, f.as_raw_fd(), 0);
            if p as isize == -1 {
                return Err(io::Error::last_os_error());
            }
            let _ = madvise(p, len, MADV_WILLNEED);
            Ok(Mapa { ptr: p as *const u8, len, _f: Some(f), respaldo: Vec::new() })
        }
    }

    impl Drop for Mapa {
        fn drop(&mut self) {
            if self._f.is_some() && self.len > 0 {
                unsafe { munmap(self.ptr as *mut c_void, self.len) };
            }
        }
    }
}
