//! Paralelismo mínimo sobre `std::thread::scope`: reparto dinámico por índices.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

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

/// Una ayuda pedida a la cuadrilla: ejecutar `f` una vez. `f` vive en la pila de quien la
/// pide, que no vuelve hasta que `cerrojo` dice que nadie la está ejecutando.
struct Tarea {
    id: u64,
    f: *const (dyn Fn() + Sync),
    cerrojo: Arc<Cerrojo>,
}
// SAFETY: `f` es `Sync` y quien la encola espera a que termine todo el que la haya cogido.
unsafe impl Send for Tarea {}

#[derive(Default)]
struct Cerrojo {
    /// Ayudas en marcha y si alguna ha fallado.
    estado: Mutex<(usize, bool)>,
    cv: Condvar,
}

#[derive(Default)]
struct Cola {
    tareas: VecDeque<Tarea>,
    ociosos: usize,
    hilos: usize,
    sig_id: u64,
}

/// Hilos que se quedan esperando trabajo entre una llamada y la siguiente: crear los hilos
/// de cada reparto costaba más que pintar una página sencilla.
struct Cuadrilla {
    cola: Mutex<Cola>,
    cv: Condvar,
}

fn cuadrilla() -> &'static Cuadrilla {
    static C: std::sync::OnceLock<Cuadrilla> = std::sync::OnceLock::new();
    C.get_or_init(|| Cuadrilla { cola: Mutex::new(Cola::default()), cv: Condvar::new() })
}

fn peon(c: &'static Cuadrilla) {
    loop {
        let t = {
            let mut q = c.cola.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(t) = q.tareas.pop_front() {
                    // Se apunta con la cola cogida: quien retira sus tareas sin empezar ve
                    // después todas las empezadas.
                    t.cerrojo.estado.lock().unwrap_or_else(|e| e.into_inner()).0 += 1;
                    break t;
                }
                q.ociosos += 1;
                q = c.cv.wait(q).unwrap_or_else(|e| e.into_inner());
                q.ociosos -= 1;
            }
        };
        // SAFETY: quien encoló la tarea sigue esperando a que el cerrojo quede a cero.
        let f = unsafe { &*t.f };
        let mal = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err();
        let mut e = t.cerrojo.estado.lock().unwrap_or_else(|e| e.into_inner());
        e.0 -= 1;
        e.1 |= mal;
        t.cerrojo.cv.notify_all();
    }
}

/// Llama a `f(i)` para cada i en 0..n, repartido entre `hilos` hilos (reparto dinámico).
/// Quien llama trabaja también; los demás hilos salen de una cuadrilla que no se deshace.
/// Una llamada hecha desde dentro de otra solo recibe ayuda de los hilos que estén libres.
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
    let trabajo = || loop {
        let i = sig.fetch_add(1, Ordering::Relaxed);
        if i >= n {
            break;
        }
        f(i);
    };
    let c = cuadrilla();
    let cerrojo = Arc::new(Cerrojo::default());
    let id = {
        let dinamico: &(dyn Fn() + Sync) = &trabajo;
        // SAFETY: solo se alarga la vida en el tipo; no se vuelve sin esperar a los peones.
        let dinamico: *const (dyn Fn() + Sync) = unsafe { std::mem::transmute(dinamico) };
        let mut q = c.cola.lock().unwrap_or_else(|e| e.into_inner());
        let id = q.sig_id;
        q.sig_id += 1;
        for _ in 1..hilos {
            q.tareas.push_back(Tarea { id, f: dinamico, cerrojo: cerrojo.clone() });
        }
        let tope = num_hilos().saturating_sub(1).max(1);
        // Un peón nuevo por cada tarea en cola que no tenga un ocioso que la coja.
        let mut sin_dueno = q.tareas.len().saturating_sub(q.ociosos);
        while q.hilos < tope && sin_dueno > 0 {
            sin_dueno -= 1;
            if std::thread::Builder::new().spawn(move || peon(c)).is_err() {
                break;
            }
            q.hilos += 1;
        }
        id
    };
    c.cv.notify_all();
    let propio = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&trabajo));
    // Las ayudas que nadie ha empezado ya no hacen falta; las empezadas se esperan.
    c.cola.lock().unwrap_or_else(|e| e.into_inner()).tareas.retain(|t| t.id != id);
    let mut e = cerrojo.estado.lock().unwrap_or_else(|e| e.into_inner());
    while e.0 > 0 {
        e = cerrojo.cv.wait(e).unwrap_or_else(|e| e.into_inner());
    }
    let mal = e.1;
    drop(e);
    if let Err(p) = propio {
        std::panic::resume_unwind(p);
    }
    if mal {
        panic!("un hilo de trabajo ha fallado");
    }
}

/// Como `para_cada`, pero recoge resultados en orden.
pub fn mapear<T: Send, F: Fn(usize) -> T + Sync>(n: usize, hilos: usize, f: F) -> Vec<T> {
    let celdas: Vec<std::sync::Mutex<Option<T>>> = (0..n).map(|_| std::sync::Mutex::new(None)).collect();
    para_cada(n, hilos, |i| {
        *celdas[i].lock().unwrap() = Some(f(i));
    });
    celdas.into_iter().map(|c| c.into_inner().unwrap().unwrap()).collect()
}
