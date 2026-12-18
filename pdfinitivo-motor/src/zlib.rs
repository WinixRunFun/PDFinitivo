//! Inflado con `pdfinitivo_inflate`: secuencial, o con varios hilos para los streams grandes.

/// Por encima de este tamaño comprimido se reparte el stream entre hilos.
const PARALELO: usize = 8 << 20;

pub fn a_vec(entrada: &[u8], out: &mut Vec<u8>) -> Result<(), ()> {
    out.clear();
    let hilos = crate::hilos::num_hilos();
    if entrada.len() >= PARALELO && hilos > 1 {
        if let Ok(v) = pdfinitivo_inflate::zlib_paralelo_a_vec(entrada, hilos) {
            *out = v;
            return Ok(());
        }
        out.clear();
    }
    pdfinitivo_inflate::zlib_a_vec(entrada, out).map_err(|_| ())
}
