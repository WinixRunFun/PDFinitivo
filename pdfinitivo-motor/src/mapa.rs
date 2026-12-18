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

impl Mapa {
    /// Devuelve al sistema las páginas enteras de `tramo` (un trozo de este mapa). El contenido
    /// no cambia: si se vuelve a leer, el sistema lo trae otra vez del fichero. Sirve para que
    /// recorrer un fichero enorme no lo deje entero en memoria.
    pub fn soltar(&self, tramo: &[u8]) {
        const PAGINA: usize = 1 << 16; // múltiplo de cualquier tamaño de página habitual
        let (base, a) = (self.ptr as usize, tramo.as_ptr() as usize);
        if self._f.is_none() || a < base || a + tramo.len() > base + self.len {
            return;
        }
        let ini = base + (a - base).next_multiple_of(PAGINA);
        let fin = base + (a + tramo.len() - base) / PAGINA * PAGINA;
        if fin > ini {
            sys::soltar(self, ini, fin - ini, ini - base);
        }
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
        fn VirtualUnlock(addr: *const c_void, bytes: usize) -> i32;
    }

    pub fn soltar(_: &Mapa, dir: usize, len: usize, _: usize) {
        // Desbloquear páginas que no están bloqueadas las saca del conjunto de trabajo.
        // SAFETY: rango dentro de la vista; no cambia el contenido ni la validez.
        unsafe { VirtualUnlock(dir as *const c_void, len) };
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

    extern "C" {
        fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
    }

    pub fn soltar(m: &Mapa, dir: usize, len: usize, desplazamiento: usize) {
        const MAP_FIXED: i32 = 0x10;
        if let Some(f) = &m._f {
            // Mapear otra vez el mismo tramo del fichero en la misma dirección sustituye las
            // páginas residentes por otras sin cargar, de forma atómica.
            // SAFETY: rango de páginas enteras dentro del mapa, mismo fichero y desplazamiento,
            // solo lectura: cualquier lectura, antes o después, ve los mismos bytes.
            unsafe { mmap(dir as *mut c_void, len, PROT_READ, MAP_PRIVATE | MAP_FIXED, f.as_raw_fd(), desplazamiento as i64) };
        }
    }

    pub fn mapear(f: File, len: usize) -> io::Result<Mapa> {
        unsafe {
            let p = mmap(core::ptr::null_mut(), len, PROT_READ, MAP_PRIVATE, f.as_raw_fd(), 0);
            if p as isize == -1 {
                return Err(io::Error::last_os_error());
            }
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

#[test]
fn soltar_no_cambia_lo_que_se_lee() {
    let ruta = std::env::temp_dir().join(format!("pdfinitivo-mapa-{}.bin", std::process::id()));
    let datos: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    std::fs::write(&ruta, &datos).unwrap();
    {
        let m = Mapa::abrir(&ruta).unwrap();
        assert_eq!(&m[..], &datos[..]);
        // Tramos enteros, a medias, vacíos y de fuera del mapa.
        m.soltar(&m[..]);
        assert_eq!(&m[..], &datos[..]);
        m.soltar(&m[70_000..2_500_001]);
        m.soltar(&m[5..9]);
        m.soltar(&m[1_000_000..1_000_000]);
        m.soltar(&datos[..]);
        assert_eq!(&m[..], &datos[..]);
        // Varios hilos leyendo mientras otro suelta.
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..20 {
                        assert_eq!(&m[..], &datos[..]);
                    }
                });
            }
            for i in 0..200 {
                m.soltar(&m[(i * 9973) % 1_000_000..]);
            }
        });
        let v = Mapa::desde_vec(datos.clone());
        v.soltar(&v[..]);
        assert_eq!(&v[..], &datos[..]);
    }
    let _ = std::fs::remove_file(&ruta);
}
