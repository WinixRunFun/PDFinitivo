//! Paralelismo mínimo sobre `std::thread::scope`: reparto dinámico por índices.

use std::sync::atomic::{AtomicUsize, Ordering};

pub fn num_hilos() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("PDFINITIVO_HILOS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4))
            .max(1)
    })
}

/// Llama a `f(i)` para cada i en 0..n, repartido entre `hilos` hilos (reparto dinámico).
pub fn para_cada<F: Fn(usize) + Sync>(n: usize, hilos: usize, f: F) {
    if n == 0 {
        return;
    }
    let hilos = hilos.min(n).max(1);
    if hilos == 1 {
        for i in 0..n {
            f(i);
        }
        return;
    }
    let sig = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 1..hilos {
            s.spawn(|| loop {
                let i = sig.fetch_add(1, Ordering::Relaxed);
                if i >= n {
                    break;
                }
                f(i);
            });
        }
        loop {
            let i = sig.fetch_add(1, Ordering::Relaxed);
            if i >= n {
                break;
            }
            f(i);
        }
    });
}

/// Como `para_cada`, pero recoge resultados en orden.
pub fn mapear<T: Send, F: Fn(usize) -> T + Sync>(n: usize, hilos: usize, f: F) -> Vec<T> {
    let celdas: Vec<std::sync::Mutex<Option<T>>> = (0..n).map(|_| std::sync::Mutex::new(None)).collect();
    para_cada(n, hilos, |i| {
        *celdas[i].lock().unwrap() = Some(f(i));
    });
    celdas.into_iter().map(|c| c.into_inner().unwrap().unwrap()).collect()
}
