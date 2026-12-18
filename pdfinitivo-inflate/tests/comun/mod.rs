#![allow(dead_code)]
use flate2::write::{DeflateEncoder, ZlibEncoder};
use flate2::{Compression, FlushCompress};
use std::io::Write;

pub struct Rng(pub u64);
impl Rng {
    pub fn sig(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn hasta(&mut self, n: u64) -> u64 {
        self.sig() % n
    }
}

pub fn zlib(datos: &[u8], nivel: u32) -> Vec<u8> {
    let mut e = ZlibEncoder::new(Vec::new(), Compression::new(nivel));
    e.write_all(datos).unwrap();
    e.finish().unwrap()
}

pub fn deflate(datos: &[u8], nivel: u32) -> Vec<u8> {
    let mut e = DeflateEncoder::new(Vec::new(), Compression::new(nivel));
    e.write_all(datos).unwrap();
    e.finish().unwrap()
}

/// zlib con vaciados (sync/full flush) cada `trozo` bytes: muchos bloques de varios tipos,
/// incluidos almacenados vacíos.
pub fn zlib_vaciados(datos: &[u8], nivel: u32, trozo: usize) -> Vec<u8> {
    let mut c = flate2::Compress::new(Compression::new(nivel), true);
    let mut out = Vec::with_capacity(datos.len() + 1024);
    let mut i = 0;
    let mut k = 0;
    while i < datos.len() {
        let f = (i + trozo).min(datos.len());
        let modo = if k % 3 == 2 { FlushCompress::Full } else { FlushCompress::Sync };
        let mut ent = &datos[i..f];
        loop {
            out.reserve(ent.len() + 1024);
            let antes = c.total_in();
            c.compress_vec(ent, &mut out, modo).unwrap();
            let usado = (c.total_in() - antes) as usize;
            ent = &ent[usado..];
            if ent.is_empty() && out.len() < out.capacity() {
                break;
            }
        }
        i = f;
        k += 1;
    }
    loop {
        out.reserve(1024);
        if let flate2::Status::StreamEnd = c.compress_vec(&[], &mut out, FlushCompress::Finish).unwrap() {
            break;
        }
    }
    out
}

/// Conjuntos de datos de prueba variados.
pub fn conjuntos() -> Vec<(String, Vec<u8>)> {
    let mut r = Rng(0x9e3779b97f4a7c15);
    let mut v: Vec<(String, Vec<u8>)> = Vec::new();
    v.push(("vacio".into(), vec![]));
    v.push(("un_byte".into(), vec![42]));
    v.push(("aleatorio_100k".into(), (0..100_000).map(|_| r.sig() as u8).collect()));
    v.push(("ceros_1m".into(), vec![0u8; 1 << 20]));
    let texto: Vec<u8> = (0..300_000)
        .map(|i| b"El veloz murcielago hindu comia feliz cardillo y kiwi. "[(i * 7 + i / 13) % 55])
        .collect();
    v.push(("texto".into(), texto));
    // Imagen RGB con ruido pequeño (como el gigapíxel).
    let mut img = Vec::with_capacity(3 * 512 * 700);
    for y in 0..700u32 {
        for x in 0..512u32 {
            let n = (r.sig() & 3) as u8;
            let base = ((x as f32 * 0.01).sin() * (y as f32 * 0.013).cos() * 60.0 + 120.0) as u8;
            if x % 100 < 5 || y % 100 < 5 {
                img.extend_from_slice(&[235, 235, 235]);
            } else {
                img.extend_from_slice(&[base + n, base / 2 + 60 + n, 130 - base / 3 + n]);
            }
        }
    }
    v.push(("rgb_ruido".into(), img));
    // Periodos 1..=40 (copias solapadas de todas las distancias cortas).
    let mut per = Vec::new();
    for p in 1..=40usize {
        let pat: Vec<u8> = (0..p).map(|_| r.sig() as u8).collect();
        for i in 0..(2000 + p * 37) {
            per.push(pat[i % p]);
        }
        per.extend((0..50).map(|_| r.sig() as u8));
    }
    v.push(("periodos".into(), per));
    // Distancia máxima: bloque aleatorio de 32768 repetido.
    let blq: Vec<u8> = (0..32768).map(|_| r.sig() as u8).collect();
    let mut lejos = blq.clone();
    lejos.extend_from_slice(&blq);
    lejos.extend_from_slice(&blq[..1000]);
    v.push(("dist_32768".into(), lejos));
    // Mezcla: tramos aleatorios, repetidos, rachas de 258+.
    let mut mezcla = Vec::new();
    while mezcla.len() < 2_000_000 {
        match r.hasta(5) {
            0 => mezcla.extend((0..r.hasta(5000)).map(|_| r.sig() as u8)),
            1 => {
                let b = r.sig() as u8;
                mezcla.extend(std::iter::repeat_n(b, 1 + r.hasta(3000) as usize));
            }
            2 if mezcla.len() > 40000 => {
                let d = 1 + r.hasta(32768) as usize;
                let n = 3 + r.hasta(600) as usize;
                let ini = mezcla.len() - d;
                for i in 0..n {
                    let b = mezcla[ini + i];
                    mezcla.push(b);
                }
            }
            _ => mezcla.extend((0..r.hasta(2000)).map(|_| b"abcabcabdabcdeABCDE0123"[r.hasta(23) as usize])),
        }
    }
    v.push(("mezcla".into(), mezcla));
    v
}
