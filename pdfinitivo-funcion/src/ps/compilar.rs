//! Compilador de funciones tipo 4: programa → IR (ejecución simbólica) → bucles → código
//! de registros vectorial.
//!
//! 1. El nivel superior del programa se parte en *bloques* que terminan en cada `if`/`ifelse`.
//! 2. Cada bloque se ejecuta simbólicamente sobre ranuras abstractas de pila: su efecto es un
//!    vector de expresiones canónicas (una por ranura de salida). Dos bloques con el mismo
//!    vector hacen exactamente lo mismo, aunque se escriban distinto (`3 1 roll`/`3 -2 roll`,
//!    `exch add`, `0 index`/`1 copy`/`dup`, `neg add`/`sub`, `exch gt`/`lt`...).
//! 3. Las secuencias consecutivas de bloques con el mismo efecto (periodo 1..=8) se
//!    convierten en un bucle con contador.
//! 4. Cada bucle se analiza: ranuras invariantes, forma «mientras c» (todas las ranuras son
//!    `c ? f(x) : x`, así que cuando `c` es falso el estado es un punto fijo), variables de
//!    inducción (`x + K` que no alimentan a nada más) y núcleo para detectar ciclos (Brent).
//! 5. Lo demás se ejecuta simbólicamente con plegado de constantes, CSE y eliminación de
//!    código muerto, y se emite código de registros que opera sobre lotes de puntos.

use super::ir::{Dag, Dinamico, Estado, FxMapa, Id, Nodo, Simb, Ty};
use super::maquina::{Instr, PlanBucle, Programa};
use super::ops::{self, Op1, Op2};
use super::sintaxis::Item;

const PERIODO_MAX: usize = 8;

#[derive(Clone, Debug, Default)]
pub struct Estadisticas {
    pub bloques: usize,
    /// (periodo en bloques, repeticiones) de cada bucle reconocido.
    pub bucles: Vec<(usize, u64)>,
    pub nodos: usize,
    /// Bucles que se emitieron con su análisis: (forma «mientras», contadores, núcleo).
    pub planes: Vec<(bool, usize, usize)>,
}

enum Segmento {
    Bloque(usize),
    Bucle { ini: usize, periodo: usize, reps: u64 },
}

struct BucleIR {
    entradas: Vec<Id>,
    salidas: Vec<Id>,
    ranuras: Vec<Id>,
    cuenta: u64,
    vivos_fuera: Vec<bool>,
    necesarios: Vec<bool>,
    salida_nodos: Vec<Option<Id>>,
}

fn ranuras_de(dag: &Dag, raiz: Id, n: usize, visto: &mut FxMapa<Id, ()>, out: &mut Vec<bool>) {
    let mut pila = vec![raiz];
    visto.clear();
    out.clear();
    out.resize(n, false);
    while let Some(i) = pila.pop() {
        if visto.insert(i, ()).is_some() {
            continue;
        }
        match dag.nodo(i) {
            Nodo::Ranura(k, _) => {
                if (k as usize) < n {
                    out[k as usize] = true
                }
            }
            _ => dag.hijos(i, &mut |h| pila.push(h)),
        }
    }
}

impl BucleIR {
    fn invariante(&self, k: usize) -> bool {
        self.salidas[k] == self.ranuras[k]
    }

    /// Ranuras que hacen falta para las vivas a la salida (punto fijo).
    fn analizar(&mut self, dag: &Dag) {
        let n = self.salidas.len();
        let mut nec: Vec<bool> = (0..n).map(|k| self.vivos_fuera[k] && !self.invariante(k)).collect();
        let mut visto = FxMapa::default();
        let mut dep = Vec::new();
        let mut hecho = vec![false; n];
        loop {
            let mut cambio = false;
            for k in 0..n {
                if nec[k] && !hecho[k] && !self.invariante(k) {
                    hecho[k] = true;
                    ranuras_de(dag, self.salidas[k], n, &mut visto, &mut dep);
                    for s in 0..n {
                        if dep[s] && !nec[s] {
                            nec[s] = true;
                            cambio = true;
                        }
                    }
                }
            }
            if !cambio {
                break;
            }
        }
        self.necesarios = nec;
    }
}

pub struct Opciones {
    /// Desactiva la detección de ciclos (para comparar con la fuerza bruta).
    pub sin_ciclos: bool,
}

pub fn compilar(items: &[Item], dominio: &[f64], nout: usize, op: &Opciones) -> Result<(Programa, Estadisticas), Dinamico> {
    let nin = dominio.len() / 2;
    let mut dag = Dag::nuevo();
    let mut est = Estadisticas::default();

    // 1. Bloques.
    let mut bloques: Vec<&[Item]> = Vec::new();
    let mut ini = 0;
    for (i, it) in items.iter().enumerate() {
        if matches!(it, Item::Si(_) | Item::SiNo(..)) {
            bloques.push(&items[ini..=i]);
            ini = i + 1;
        }
    }
    if ini < items.len() {
        bloques.push(&items[ini..]);
    }
    est.bloques = bloques.len();

    // 2. Efecto canónico de cada bloque sobre ranuras abstractas.
    let claves = claves_de_bloques(&mut dag, &bloques, nin);

    // 3. Repeticiones → bucles.
    let segmentos = segmentar(&claves);

    // 4. Ejecución simbólica del programa con los bucles como nodos opacos.
    let mut e = Estado { pila: (0..nin as u32).map(|i| dag.entrada(i)).collect(), err: dag.cb(false), abortado: false };
    let mut bucles: Vec<BucleIR> = Vec::new();
    for s in &segmentos {
        if e.abortado {
            break;
        }
        match *s {
            Segmento::Bloque(i) => Simb { dag: &mut dag }.ejecutar(bloques[i], &mut e)?,
            Segmento::Bucle { ini, periodo, reps } => {
                let tipos: Vec<Ty> = std::iter::once(Ty::B).chain(e.pila.iter().map(|&x| dag.ty(x))).collect();
                let ranuras: Vec<Id> = tipos.iter().enumerate().map(|(k, &t)| dag.ranura(k as u32, t)).collect();
                let mut eb = Estado { pila: ranuras[1..].to_vec(), err: ranuras[0], abortado: false };
                let mut s = Simb { dag: &mut dag };
                let mut ok = true;
                for b in &bloques[ini..ini + periodo] {
                    if s.ejecutar(b, &mut eb).is_err() {
                        ok = false;
                        break;
                    }
                }
                let salidas: Vec<Id> = std::iter::once(eb.err).chain(eb.pila.iter().copied()).collect();
                if !ok || eb.abortado || salidas.len() != tipos.len() || salidas.iter().zip(&tipos).any(|(&x, &t)| dag.ty(x) != t) {
                    // No se puede tratar como bucle: se desenrolla.
                    for r in 0..reps as usize {
                        for b in &bloques[ini..ini + periodo] {
                            let _ = r;
                            Simb { dag: &mut dag }.ejecutar(b, &mut e)?;
                        }
                    }
                    continue;
                }
                est.bucles.push((periodo, reps));
                let l = bucles.len() as u32;
                let entradas: Vec<Id> = std::iter::once(e.err).chain(e.pila.iter().copied()).collect();
                let n = salidas.len();
                let mut nuevo = Vec::with_capacity(n);
                let mut salida_nodos = vec![None; n];
                for k in 0..n {
                    if salidas[k] == ranuras[k] {
                        nuevo.push(entradas[k]);
                    } else {
                        let id = dag.salida_bucle(l, k as u32, tipos[k]);
                        salida_nodos[k] = Some(id);
                        nuevo.push(id);
                    }
                }
                bucles.push(BucleIR {
                    entradas,
                    salidas,
                    ranuras,
                    cuenta: reps,
                    vivos_fuera: vec![false; n],
                    necesarios: vec![false; n],
                    salida_nodos,
                });
                e.err = nuevo[0];
                e.pila = nuevo[1..].to_vec();
            }
        }
    }

    // 5. Salidas.
    let siempre_error = e.abortado || e.pila.len() < nout || e.pila[e.pila.len() - nout..].iter().any(|&x| dag.ty(x) != Ty::N);
    let salidas: Vec<Id> = if siempre_error { Vec::new() } else { e.pila[e.pila.len() - nout..].to_vec() };
    let err = if siempre_error { None } else { Some(e.err) };

    let prog = generar_principal(&mut dag, &mut bucles, &salidas, err, dominio, op, &mut est);
    est.nodos = dag.nodos.len();
    let mut prog = prog;
    prog.siempre_error = siempre_error;
    Ok((prog, est))
}

/// Clave canónica de cada bloque (None si no se puede calcular).
fn claves_de_bloques(dag: &mut Dag, bloques: &[&[Item]], nin: usize) -> Vec<Option<u32>> {
    let mut memo: FxMapa<(&[Item], Vec<Ty>), (Option<u32>, Option<Vec<Ty>>)> = FxMapa::default();
    let mut ids: FxMapa<Vec<u32>, u32> = FxMapa::default();
    let mut tipos: Option<Vec<Ty>> = Some(vec![Ty::N; nin]);
    let mut claves = Vec::with_capacity(bloques.len());
    for &b in bloques {
        let Some(t) = tipos.take() else {
            claves.push(None);
            continue;
        };
        let clave = (b, t);
        if let Some((k, ts)) = memo.get(&clave) {
            claves.push(*k);
            tipos = ts.clone();
            continue;
        }
        let t = &clave.1;
        let err = dag.ranura(0, Ty::B);
        let pila: Vec<Id> = t.iter().enumerate().map(|(i, &ty)| dag.ranura(i as u32 + 1, ty)).collect();
        let mut e = Estado { pila, err, abortado: false };
        let r = Simb { dag }.ejecutar(b, &mut e);
        let (k, ts) = match r {
            Err(_) => (None, None),
            Ok(()) if e.abortado => (None, None),
            Ok(()) => {
                let mut v: Vec<u32> = vec![t.len() as u32];
                v.extend(t.iter().map(|&x| (x == Ty::B) as u32));
                v.push(e.err);
                v.extend(e.pila.iter().copied());
                let nid = ids.len() as u32;
                let id = *ids.entry(v).or_insert(nid);
                let ts: Vec<Ty> = e.pila.iter().map(|&x| dag.ty(x)).collect();
                (Some(id), Some(ts))
            }
        };
        claves.push(k);
        tipos = ts.clone();
        memo.insert(clave, (k, ts));
    }
    claves
}

/// Reconoce repeticiones consecutivas (periodo 1..=PERIODO_MAX bloques) con avaricia.
fn segmentar(claves: &[Option<u32>]) -> Vec<Segmento> {
    let n = claves.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        let mut mejor = (0usize, 0usize); // (cobertura, periodo)
        if claves[i].is_some() {
            for p in 1..=PERIODO_MAX {
                if i + 2 * p > n || claves[i..i + p].iter().any(|k| k.is_none()) {
                    break;
                }
                let mut reps = 1;
                while i + (reps + 1) * p <= n && claves[i + reps * p..i + (reps + 1) * p] == claves[i..i + p] {
                    reps += 1;
                }
                let cob = reps * p;
                if reps >= 2 && cob > mejor.0 {
                    mejor = (cob, p);
                }
            }
        }
        if mejor.0 >= 4 {
            let p = mejor.1;
            out.push(Segmento::Bucle { ini: i, periodo: p, reps: (mejor.0 / p) as u64 });
            i += mejor.0;
        } else {
            out.push(Segmento::Bloque(i));
            i += 1;
        }
    }
    out
}

struct Asignador {
    libres: Vec<u32>,
    nregs: u32,
}
impl Asignador {
    fn tomar(&mut self) -> u32 {
        self.libres.pop().unwrap_or_else(|| {
            self.nregs += 1;
            self.nregs - 1
        })
    }
}

enum Evento {
    Nodo(Id),
    Bucle(u32),
}

/// Emite instrucciones para los nodos de `orden` (ascendente, ya alcanzables).
/// `fijos`: nodos hoja con registro propio. `destinos`: raíces que deben quedar en un registro dado.
/// `bucle_ev`: para eventos de bucle, (entradas, salidas (ranura, nodo)).
#[allow(clippy::too_many_arguments)]
fn emitir(
    dag: &Dag,
    eventos: &[Evento],
    raices: &[Id],
    destinos: &[(Id, u32)],
    fijos: &FxMapa<Id, u32>,
    base: u32,
    bucle_usos: &dyn Fn(u32) -> (Vec<Id>, Vec<(usize, Id)>),
) -> (Vec<Instr>, u32, FxMapa<Id, u32>) {
    // Último uso de cada nodo.
    let mut ultimo: FxMapa<Id, usize> = FxMapa::default();
    for (p, ev) in eventos.iter().enumerate() {
        match *ev {
            Evento::Nodo(id) => dag.hijos(id, &mut |h| {
                ultimo.insert(h, p);
            }),
            Evento::Bucle(l) => {
                for h in bucle_usos(l).0 {
                    ultimo.insert(h, p);
                }
            }
        }
    }
    for &r in raices.iter().chain(destinos.iter().map(|(r, _)| r)) {
        ultimo.insert(r, usize::MAX);
    }
    let mut dest: FxMapa<Id, u32> = FxMapa::default();
    for &(id, r) in destinos {
        if !fijos.contains_key(&id) {
            dest.entry(id).or_insert(r);
        }
    }
    let mut a = Asignador { libres: Vec::new(), nregs: base };
    let mut reg: FxMapa<Id, u32> = fijos.clone();
    let mut instrs = Vec::new();
    let mut ops: Vec<Id> = Vec::with_capacity(3);
    let liberable = |id: Id, dest: &FxMapa<Id, u32>| !fijos.contains_key(&id) && !dest.contains_key(&id);
    for (p, ev) in eventos.iter().enumerate() {
        ops.clear();
        match *ev {
            Evento::Nodo(id) => {
                if reg.contains_key(&id) {
                    continue;
                }
                let d = match dest.get(&id) {
                    Some(&r) => r,
                    None => a.tomar(),
                };
                reg.insert(id, d);
                let g = |x: Id| reg[&x];
                let ins = match dag.nodo(id) {
                    Nodo::Op1(o, x) => Instr::Op1 { o, d, a: g(x) },
                    Nodo::Op2(o, x, y) => Instr::Op2 { o, d, a: g(x), b: g(y) },
                    Nodo::Sel(c, x, y) => Instr::Sel { d, c: g(c), a: g(x), b: g(y) },
                    n => unreachable!("nodo sin instrucción: {n:?}"),
                };
                instrs.push(ins);
                dag.hijos(id, &mut |h| {
                    if !ops.contains(&h) {
                        ops.push(h)
                    }
                });
                if !ultimo.contains_key(&id) && liberable(id, &dest) {
                    a.libres.push(d);
                }
            }
            Evento::Bucle(l) => {
                let (ins, outs) = bucle_usos(l);
                let rins: Vec<u32> = ins.iter().map(|x| reg[x]).collect();
                let mut routs = Vec::new();
                for (k, id) in outs {
                    let d = a.tomar();
                    reg.insert(id, d);
                    routs.push((k, d));
                }
                instrs.push(Instr::Bucle { plan: l, ins: rins, outs: routs });
                for h in ins {
                    if !ops.contains(&h) {
                        ops.push(h)
                    }
                }
            }
        }
        for &h in &ops {
            if ultimo.get(&h) == Some(&p) && liberable(h, &dest) {
                a.libres.push(reg[&h]);
            }
        }
    }
    // Raíces que no quedaron en su registro designado.
    for &(id, r) in destinos {
        if reg[&id] != r {
            instrs.push(Instr::Op1 { o: Op1::Copia, d: r, a: reg[&id] });
        }
    }
    (instrs, a.nregs, reg)
}

fn generar_principal(
    dag: &mut Dag,
    bucles: &mut [BucleIR],
    salidas: &[Id],
    err: Option<Id>,
    dominio: &[f64],
    op: &Opciones,
    est: &mut Estadisticas,
) -> Programa {
    let nin = dominio.len() / 2;
    let mut raices: Vec<Id> = salidas.to_vec();
    if let Some(e) = err {
        raices.push(e);
    }
    // Alcanzables, con la vida de las ranuras de los bucles (punto fijo).
    let mut visto: FxMapa<Id, ()> = FxMapa::default();
    let mut pila: Vec<Id> = raices.clone();
    while let Some(i) = pila.pop() {
        if visto.insert(i, ()).is_some() {
            continue;
        }
        match dag.nodo(i) {
            Nodo::SalidaBucle(l, k) => {
                let b = &mut bucles[l as usize];
                if !b.vivos_fuera[k as usize] {
                    b.vivos_fuera[k as usize] = true;
                    b.analizar(dag);
                    for s in 0..b.salidas.len() {
                        if b.necesarios[s] || (b.invariante(s) && necesita_invariante(dag, b, s)) {
                            pila.push(b.entradas[s]);
                        }
                    }
                }
            }
            _ => dag.hijos(i, &mut |h| pila.push(h)),
        }
    }
    let mut orden: Vec<Id> = visto.keys().copied().collect();
    orden.sort_unstable();

    // Planes de los bucles vivos.
    let mut planes: Vec<Option<PlanBucle>> = Vec::new();
    let mut usos: Vec<(Vec<Id>, Vec<(usize, Id)>)> = Vec::new();
    for b in bucles.iter() {
        if !b.vivos_fuera.iter().any(|&v| v) {
            planes.push(None);
            usos.push((Vec::new(), Vec::new()));
            continue;
        }
        let (plan, ins, outs) = plan_bucle(dag, b, op, est);
        planes.push(Some(plan));
        usos.push((ins, outs));
    }

    // Registros fijos: las entradas. Las constantes toman registro cuando alguien las pide.
    let mut entradas = vec![u32::MAX; nin];
    let mut fijos: FxMapa<Id, u32> = FxMapa::default();
    let mut nfijos = 0u32;
    for &i in &orden {
        if let Nodo::Entrada(k) = dag.nodo(i) {
            fijos.insert(i, nfijos);
            entradas[k as usize] = nfijos;
            nfijos += 1;
        }
    }
    let mut eventos = Vec::new();
    let mut emitido = vec![false; bucles.len()];
    for &i in &orden {
        match dag.nodo(i) {
            Nodo::Const(..) | Nodo::Entrada(_) | Nodo::Ranura(..) => {}
            Nodo::SalidaBucle(l, _) => {
                if !emitido[l as usize] {
                    emitido[l as usize] = true;
                    eventos.push(Evento::Bucle(l));
                }
            }
            _ => eventos.push(Evento::Nodo(i)),
        }
    }
    let rg = rangos(dag, &orden, dominio);
    let err = err.filter(|&e| dag.constante(e) != Some(0.0));
    let mut raices: Vec<Id> = salidas.to_vec();
    raices.extend(err);
    let m = emitir_principal(dag, &eventos, &raices, fijos, nfijos, &rg, &usos);
    Programa {
        siempre_error: false,
        instrs: m.instrs,
        nregs: m.nregs as usize,
        nregs_e: m.nregs_e as usize,
        consts: m.consts,
        entradas,
        salidas: salidas.iter().map(|s| m.reg[s]).collect(),
        err: err.map(|e| m.reg[&e]),
        bucles: planes.into_iter().map(|p| p.unwrap_or_default()).collect(),
    }
}

/// Lo que se sabe del valor de un nodo: está en [lo, hi] y, si `entero`, no tiene decimales.
#[derive(Clone, Copy)]
struct Rango {
    lo: f64,
    hi: f64,
    entero: bool,
}

/// Mayor entero que el carril estrecho (`f32`) representa sin huecos.
const ESTRECHO_MAX: f64 = 16777216.0;
/// Las cotas enteras se calculan en `f64`: por encima de 2^53 ya no serían exactas.
const COTA_MAX: f64 = 9007199254740992.0;

impl Rango {
    fn estrecho(&self) -> bool {
        self.entero && self.lo.abs() <= ESTRECHO_MAX && self.hi.abs() <= ESTRECHO_MAX
    }
}

/// Intervalo de cada nodo del nivel superior (los que no aparecen no tienen cota conocida).
/// Solo se propagan cotas exactas: enteros por debajo de 2^53 y operaciones monótonas.
fn rangos(dag: &Dag, orden: &[Id], dominio: &[f64]) -> FxMapa<Id, Rango> {
    let mut m: FxMapa<Id, Rango> = FxMapa::default();
    let ent = |lo: f64, hi: f64| (lo.abs() <= COTA_MAX && hi.abs() <= COTA_MAX).then_some(Rango { lo, hi, entero: true });
    for &i in orden {
        let g = |x: Id| m.get(&x).copied();
        let r: Option<Rango> = if dag.ty(i) == Ty::B {
            Some(Rango { lo: 0.0, hi: 1.0, entero: true })
        } else {
            match dag.nodo(i) {
                Nodo::Const(b, _) => {
                    let v = f64::from_bits(b);
                    v.is_finite().then_some(Rango { lo: v, hi: v, entero: v.trunc() == v })
                }
                Nodo::Entrada(k) => {
                    let (a, b) = (dominio[2 * k as usize], dominio[2 * k as usize + 1]);
                    (a.is_finite() && b.is_finite()).then_some(Rango { lo: a.min(b), hi: a.max(b), entero: false })
                }
                Nodo::Op1(o, x) => g(x).and_then(|r| match o {
                    Op1::Neg => Some(Rango { lo: -r.hi, hi: -r.lo, entero: r.entero }),
                    Op1::Abs => {
                        let (a, b) = (r.lo.abs(), r.hi.abs());
                        let lo = if r.lo <= 0.0 && r.hi >= 0.0 { 0.0 } else { a.min(b) };
                        Some(Rango { lo, hi: a.max(b), entero: r.entero })
                    }
                    Op1::Trunc => ent(r.lo.trunc(), r.hi.trunc()),
                    Op1::Floor => ent(r.lo.floor(), r.hi.floor()),
                    Op1::Ceil => ent(r.lo.ceil(), r.hi.ceil()),
                    Op1::Round => ent(ops::redondear(r.lo), ops::redondear(r.hi)),
                    _ => None,
                }),
                Nodo::Op2(o, x, y) => match (o, g(x), g(y)) {
                    (Op2::Add, Some(a), Some(b)) if a.entero && b.entero => ent(a.lo + b.lo, a.hi + b.hi),
                    (Op2::Sub, Some(a), Some(b)) if a.entero && b.entero => ent(a.lo - b.hi, a.hi - b.lo),
                    (Op2::Mul, Some(a), Some(b)) if a.entero && b.entero => {
                        let v = [a.lo * b.lo, a.lo * b.hi, a.hi * b.lo, a.hi * b.hi];
                        ent(v.iter().copied().fold(f64::INFINITY, f64::min), v.iter().copied().fold(f64::NEG_INFINITY, f64::max))
                    }
                    // Resto truncado: signo del dividendo y menor que el divisor.
                    (Op2::Mod, Some(a), Some(b)) if b.lo == b.hi && b.lo.trunc() != 0.0 && b.lo.abs() <= COTA_MAX && a.lo.abs() <= COTA_MAX && a.hi.abs() <= COTA_MAX => {
                        let tope = b.lo.trunc().abs() - 1.0;
                        let lo = if a.lo < 0.0 { -tope.min((-a.lo).trunc()) } else { 0.0 };
                        let hi = if a.hi > 0.0 { tope.min(a.hi.trunc()) } else { 0.0 };
                        ent(lo, hi)
                    }
                    _ => None,
                },
                Nodo::Sel(_, a, b) => match (g(a), g(b)) {
                    (Some(a), Some(b)) => Some(Rango { lo: a.lo.min(b.lo), hi: a.hi.max(b.hi), entero: a.entero && b.entero }),
                    _ => None,
                },
                _ => None,
            }
        };
        if let Some(r) = r {
            m.insert(i, r);
        }
    }
    m
}

/// ¿El nodo se puede calcular en el carril estrecho con el mismo resultado que en `f64`?
/// Hace falta que él y sus operandos sean enteros de hasta 2^24 (o booleanos): entonces
/// sumas, restas y productos son exactos también en `f32`.
fn nodo_estrecho(dag: &Dag, i: Id, rg: &FxMapa<Id, Rango>) -> bool {
    let est = |x: Id| rg.get(&x).is_some_and(|r| r.estrecho());
    if !est(i) {
        return false;
    }
    match dag.nodo(i) {
        Nodo::Op1(o, x) => matches!(o, Op1::Neg | Op1::Abs | Op1::NotB | Op1::Trunc | Op1::Floor | Op1::Ceil | Op1::Round) && est(x),
        Nodo::Op2(o, x, y) => match o {
            Op2::Add | Op2::Sub | Op2::Mul | Op2::Lt | Op2::Le | Op2::EqN | Op2::NeN | Op2::EqB | Op2::NeB | Op2::AndB | Op2::OrB | Op2::XorB => est(x) && est(y),
            Op2::Mod => match (rg.get(&x), dag.constante(y)) {
                (Some(a), Some(p)) => a.estrecho() && a.lo >= 0.0 && p.trunc() == p && p >= 1.0 && a.hi + p <= ESTRECHO_MAX,
                _ => false,
            },
            _ => false,
        },
        Nodo::Sel(c, a, b) => est(c) && est(a) && est(b),
        _ => false,
    }
}

struct Emitido {
    instrs: Vec<Instr>,
    nregs: u32,
    nregs_e: u32,
    consts: Vec<(u32, f64)>,
    /// Registro ancho de cada raíz.
    reg: FxMapa<Id, u32>,
}

/// Código del nivel superior, con dos juegos de registros: anchos (`f64`) y estrechos (`f32`).
/// Un nodo puede tener copia en los dos; las conversiones se emiten cuando alguien las pide.
struct Mixto<'a> {
    dag: &'a Dag,
    instrs: Vec<Instr>,
    ancho: Asignador,
    estr: Asignador,
    rw: FxMapa<Id, u32>,
    re: FxMapa<Id, u32>,
    consts: Vec<(u32, f64)>,
}

impl Mixto<'_> {
    fn w(&mut self, id: Id) -> u32 {
        if let Some(&r) = self.rw.get(&id) {
            return r;
        }
        let r = if let Some(v) = self.dag.constante(id) {
            // Registro nuevo, nunca reutilizado: se rellena una vez al empezar el lote.
            self.ancho.nregs += 1;
            self.consts.push((self.ancho.nregs - 1, v));
            self.ancho.nregs - 1
        } else {
            let d = self.ancho.tomar();
            self.instrs.push(Instr::Ensanchar { d, a: self.re[&id] });
            d
        };
        self.rw.insert(id, r);
        r
    }

    fn e(&mut self, id: Id) -> u32 {
        if let Some(&r) = self.re.get(&id) {
            return r;
        }
        let d = self.estr.tomar();
        match self.dag.constante(id) {
            Some(v) => self.instrs.push(Instr::ConstE { d, k: v as f32 }),
            None => self.instrs.push(Instr::Estrechar { d, a: self.rw[&id] }),
        }
        self.re.insert(id, d);
        d
    }

    /// Devuelve los registros de un nodo que ya no se usa (las constantes anchas se quedan).
    fn soltar(&mut self, id: Id, fijos: &FxMapa<Id, u32>) {
        if fijos.contains_key(&id) {
            return;
        }
        if let Some(r) = self.re.remove(&id) {
            self.estr.libres.push(r);
        }
        if self.dag.constante(id).is_none() {
            if let Some(r) = self.rw.remove(&id) {
                self.ancho.libres.push(r);
            }
        }
    }
}

fn emitir_principal(
    dag: &Dag,
    eventos: &[Evento],
    raices: &[Id],
    fijos: FxMapa<Id, u32>,
    base: u32,
    rg: &FxMapa<Id, Rango>,
    usos: &[(Vec<Id>, Vec<(usize, Id)>)],
) -> Emitido {
    // Último uso de cada nodo.
    let mut ultimo: FxMapa<Id, usize> = FxMapa::default();
    for (p, ev) in eventos.iter().enumerate() {
        match *ev {
            Evento::Nodo(id) => dag.hijos(id, &mut |h| {
                ultimo.insert(h, p);
            }),
            Evento::Bucle(l) => {
                for &h in &usos[l as usize].0 {
                    ultimo.insert(h, p);
                }
            }
        }
    }
    for &r in raices {
        ultimo.insert(r, usize::MAX);
    }
    let mut m = Mixto {
        dag,
        instrs: Vec::new(),
        ancho: Asignador { libres: Vec::new(), nregs: base },
        estr: Asignador { libres: Vec::new(), nregs: 0 },
        rw: fijos.clone(),
        re: FxMapa::default(),
        consts: Vec::new(),
    };
    let mut ops: Vec<Id> = Vec::with_capacity(3);
    for (p, ev) in eventos.iter().enumerate() {
        ops.clear();
        match *ev {
            Evento::Nodo(id) => {
                // Los operandos primero (pueden emitir conversiones); el destino después,
                // para que nunca coincida con uno de ellos.
                if nodo_estrecho(dag, id, rg) {
                    let ins = match dag.nodo(id) {
                        Nodo::Op1(o, x) => {
                            let a = m.e(x);
                            let o = if matches!(o, Op1::Neg | Op1::Abs | Op1::NotB) { o } else { Op1::Copia };
                            Instr::Op1E { o, d: 0, a }
                        }
                        Nodo::Op2(o, x, y) => match (dag.constante(x), dag.constante(y)) {
                            (_, Some(k)) if o == Op2::Mod => Instr::ModKE { d: 0, a: m.e(x), p: k as f32 },
                            (None, Some(k)) => Instr::Op2KE { o, d: 0, a: m.e(x), k: k as f32, inv: false },
                            (Some(k), None) => Instr::Op2KE { o, d: 0, a: m.e(y), k: k as f32, inv: true },
                            _ => {
                                let (a, b) = (m.e(x), m.e(y));
                                Instr::Op2E { o, d: 0, a, b }
                            }
                        },
                        Nodo::Sel(c, x, y) => {
                            let (c, a, b) = (m.e(c), m.e(x), m.e(y));
                            Instr::SelE { d: 0, c, a, b }
                        }
                        n => unreachable!("nodo sin instrucción: {n:?}"),
                    };
                    let nd = m.estr.tomar();
                    m.re.insert(id, nd);
                    m.instrs.push(match ins {
                        Instr::Op1E { o, a, .. } => Instr::Op1E { o, d: nd, a },
                        Instr::Op2E { o, a, b, .. } => Instr::Op2E { o, d: nd, a, b },
                        Instr::Op2KE { o, a, k, inv, .. } => Instr::Op2KE { o, d: nd, a, k, inv },
                        Instr::ModKE { a, p, .. } => Instr::ModKE { d: nd, a, p },
                        Instr::SelE { c, a, b, .. } => Instr::SelE { d: nd, c, a, b },
                        _ => unreachable!(),
                    });
                } else {
                    let ins = match dag.nodo(id) {
                        Nodo::Op1(o, x) => Instr::Op1 { o, d: 0, a: m.w(x) },
                        Nodo::Op2(o, x, y) => {
                            let (a, b) = (m.w(x), m.w(y));
                            Instr::Op2 { o, d: 0, a, b }
                        }
                        Nodo::Sel(c, x, y) => {
                            let (c, a, b) = (m.w(c), m.w(x), m.w(y));
                            Instr::Sel { d: 0, c, a, b }
                        }
                        n => unreachable!("nodo sin instrucción: {n:?}"),
                    };
                    let nd = m.ancho.tomar();
                    m.rw.insert(id, nd);
                    m.instrs.push(match ins {
                        Instr::Op1 { o, a, .. } => Instr::Op1 { o, d: nd, a },
                        Instr::Op2 { o, a, b, .. } => Instr::Op2 { o, d: nd, a, b },
                        Instr::Sel { c, a, b, .. } => Instr::Sel { d: nd, c, a, b },
                        _ => unreachable!(),
                    });
                }
                dag.hijos(id, &mut |h| {
                    if !ops.contains(&h) {
                        ops.push(h)
                    }
                });
                if !ultimo.contains_key(&id) {
                    m.soltar(id, &fijos);
                }
            }
            Evento::Bucle(l) => {
                let (ins, outs) = &usos[l as usize];
                let rins: Vec<u32> = ins.iter().map(|&x| m.w(x)).collect();
                let mut routs = Vec::new();
                for &(k, id) in outs {
                    let d = m.ancho.tomar();
                    m.rw.insert(id, d);
                    routs.push((k, d));
                }
                m.instrs.push(Instr::Bucle { plan: l, ins: rins, outs: routs });
                for &h in ins {
                    if !ops.contains(&h) {
                        ops.push(h)
                    }
                }
            }
        }
        for &h in &ops {
            if ultimo.get(&h) == Some(&p) {
                m.soltar(h, &fijos);
            }
        }
    }
    let reg: FxMapa<Id, u32> = raices.iter().map(|&r| (r, m.w(r))).collect();
    Emitido { instrs: m.instrs, nregs: m.ancho.nregs, nregs_e: m.estr.nregs, consts: m.consts, reg }
}

/// ¿Alguna ranura necesaria depende de la invariante `s`?
fn necesita_invariante(dag: &Dag, b: &BucleIR, s: usize) -> bool {
    let n = b.salidas.len();
    let mut visto = FxMapa::default();
    let mut dep = Vec::new();
    for k in 0..n {
        if b.necesarios[k] && !b.invariante(k) {
            ranuras_de(dag, b.salidas[k], n, &mut visto, &mut dep);
            if dep[s] {
                return true;
            }
        }
    }
    false
}

/// Si `id` es la ranura `r` más un entero que se elige con condiciones ajenas a ella, el mayor
/// valor absoluto de lo que puede sumar una vuelta.
fn paso_acumulador(dag: &Dag, id: Id, r: Id, k: usize, n: usize) -> Option<f64> {
    if id == r {
        return Some(0.0);
    }
    let suma = |x: Id, c: Id| -> Option<f64> {
        let v = dag.constante(c).filter(|v| v.is_finite() && v.trunc() == *v)?;
        Some(paso_acumulador(dag, x, r, k, n)? + v.abs())
    };
    match dag.nodo(id) {
        Nodo::Op2(Op2::Add, x, y) => suma(x, y).or_else(|| suma(y, x)),
        Nodo::Op2(Op2::Sub, x, y) => suma(x, y),
        Nodo::Sel(c, x, y) => {
            let (mut visto, mut dep) = (FxMapa::default(), Vec::new());
            ranuras_de(dag, c, n, &mut visto, &mut dep);
            if dep[k] {
                return None;
            }
            Some(paso_acumulador(dag, x, r, k, n)?.max(paso_acumulador(dag, y, r, k, n)?))
        }
        _ => None,
    }
}

/// Analiza un bucle y genera su cuerpo. Devuelve el plan, los nodos de entrada (variables y
/// luego invariantes) y las salidas vivas (índice de variable, nodo SalidaBucle).
fn plan_bucle(dag: &mut Dag, b: &BucleIR, op: &Opciones, est: &mut Estadisticas) -> (PlanBucle, Vec<Id>, Vec<(usize, Id)>) {
    let n = b.salidas.len();
    let vars: Vec<usize> = (0..n).filter(|&k| b.necesarios[k] && !b.invariante(k)).collect();
    let invs: Vec<usize> = (0..n).filter(|&k| b.invariante(k) && necesita_invariante(dag, b, k)).collect();
    let ni = invs.len();

    // Forma «mientras c»: toda variable es Sel(c, t, ranura propia) con la misma c.
    let mut guardia: Option<Id> = None;
    let mut forma = true;
    for &k in &vars {
        match dag.nodo(b.salidas[k]) {
            Nodo::Sel(c, _, f) if f == b.ranuras[k] => match guardia {
                None => guardia = Some(c),
                Some(g) if g == c => {}
                _ => forma = false,
            },
            _ => forma = false,
        }
    }
    if !forma {
        guardia = None;
    }
    let paso: Vec<Id> = vars
        .iter()
        .map(|&k| match (guardia, dag.nodo(b.salidas[k])) {
            (Some(_), Nodo::Sel(_, t, _)) => t,
            _ => b.salidas[k],
        })
        .collect();

    // Variables de inducción.
    let mut visto = FxMapa::default();
    let mut dep = Vec::new();
    let mut usadas_por_otros = vec![false; n];
    for (i, &p) in paso.iter().enumerate() {
        ranuras_de(dag, p, n, &mut visto, &mut dep);
        for s in 0..n {
            if dep[s] && s != vars[i] {
                usadas_por_otros[s] = true;
            }
        }
    }
    if let Some(g) = guardia {
        ranuras_de(dag, g, n, &mut visto, &mut dep);
        for s in 0..n {
            if dep[s] {
                usadas_por_otros[s] = true;
            }
        }
    }
    // Los contadores salen del cuerpo: su valor se calcula a la salida a partir del número
    // de vueltas de cada carril.
    let mut contadores: Vec<(usize, f64)> = Vec::new();
    let mut resto: Vec<(usize, Id)> = Vec::new();
    for (i, &k) in vars.iter().enumerate() {
        let r = b.ranuras[k];
        let inc = match dag.nodo(paso[i]) {
            Nodo::Op2(Op2::Add, x, y) if x == r => dag.constante(y),
            Nodo::Op2(Op2::Add, x, y) if y == r => dag.constante(x),
            Nodo::Op2(Op2::Sub, x, y) if x == r => dag.constante(y).map(|v| -v),
            _ => None,
        };
        match inc {
            Some(kk) if kk.is_finite() && !usadas_por_otros[k] && dag.ty(r) == Ty::N => contadores.push((k, kk)),
            _ => resto.push((k, paso[i])),
        }
    }
    let vars: Vec<usize> = resto.iter().map(|x| x.0).collect();
    let paso: Vec<Id> = resto.iter().map(|x| x.1).collect();
    let nv = vars.len();
    // Contadores condicionales (`c ? x + K : x`): nadie más los lee, así que no deciden si el
    // bucle entra en un ciclo. Se quedan en el cuerpo, pero fuera del estado.
    let mut acumuladores: Vec<(usize, f64)> = Vec::new();
    for (i, &k) in vars.iter().enumerate() {
        if usadas_por_otros[k] || dag.ty(b.ranuras[k]) != Ty::N {
            continue;
        }
        if let Some(kmax) = paso_acumulador(dag, paso[i], b.ranuras[k], k, n) {
            acumuladores.push((i, kmax));
        }
    }
    let nucleo: Vec<usize> = (0..nv).filter(|i| !acumuladores.iter().any(|a| a.0 == *i)).collect();

    // Registros del cuerpo: [A][B][invariantes][constantes][temporales].
    let reg_a = |i: usize| i as u32;
    let reg_b = |i: usize| (nv + i) as u32;
    let reg_inv = |j: usize| (2 * nv + j) as u32;
    let mut raices: Vec<Id> = paso.clone();
    if let Some(g) = guardia {
        raices.push(g);
    }
    // Alcanzables desde las raíces, sin entrar en las ranuras.
    let mut alc: FxMapa<Id, ()> = FxMapa::default();
    let mut pila = raices.clone();
    while let Some(i) = pila.pop() {
        if alc.insert(i, ()).is_some() {
            continue;
        }
        dag.hijos(i, &mut |h| pila.push(h));
    }
    let mut orden: Vec<Id> = alc.keys().copied().collect();
    orden.sort_unstable();
    let mut consts = Vec::new();
    let mut fijos_c: FxMapa<Id, u32> = FxMapa::default();
    let mut nf = (2 * nv + ni) as u32;
    for &i in &orden {
        if let Nodo::Const(bits, _) = dag.nodo(i) {
            fijos_c.insert(i, nf);
            consts.push((nf, f64::from_bits(bits)));
            nf += 1;
        }
    }
    let eventos: Vec<Evento> = orden
        .iter()
        .filter(|&&i| !matches!(dag.nodo(i), Nodo::Const(..) | Nodo::Ranura(..)))
        .map(|&i| Evento::Nodo(i))
        .collect();
    // La guardia va a un registro reservado, igual en las dos paridades.
    let greg = nf;
    let base = nf + 1;
    let mut cuerpos: [Vec<Instr>; 2] = [Vec::new(), Vec::new()];
    let mut nregs = base;
    for (par, cuerpo) in cuerpos.iter_mut().enumerate() {
        let mut fijos = fijos_c.clone();
        for (i, &k) in vars.iter().enumerate() {
            fijos.insert(b.ranuras[k], if par == 0 { reg_a(i) } else { reg_b(i) });
        }
        for (j, &k) in invs.iter().enumerate() {
            fijos.insert(b.ranuras[k], reg_inv(j));
        }
        let mut destinos: Vec<(Id, u32)> = paso.iter().enumerate().map(|(i, &p)| (p, if par == 0 { reg_b(i) } else { reg_a(i) })).collect();
        if let Some(g) = guardia {
            destinos.push((g, greg));
        }
        let (ins, nr, _) = emitir(dag, &eventos, &raices, &destinos, &fijos, base, &|_| unreachable!());
        nregs = nregs.max(nr);
        *cuerpo = ins;
    }
    let guardia_reg = guardia.map(|_| greg);

    let ins: Vec<Id> = vars.iter().chain(invs.iter()).chain(contadores.iter().map(|(k, _)| k)).map(|&k| b.entradas[k]).collect();
    // Salidas: índice < nv = variable del cuerpo; nv + i = contador i.
    let outs: Vec<(usize, Id)> = vars
        .iter()
        .chain(contadores.iter().map(|(k, _)| k))
        .enumerate()
        .filter_map(|(i, &k)| if b.vivos_fuera[k] { b.salida_nodos[k].map(|id| (i, id)) } else { None })
        .collect();
    est.planes.push((guardia.is_some(), contadores.len(), nucleo.len()));
    let plan = PlanBucle {
        cuenta: b.cuenta,
        nvar: nv,
        ninv: ni,
        nregs: nregs as usize,
        consts,
        cuerpos,
        guardia: guardia_reg,
        nucleo,
        contadores: contadores.iter().map(|x| x.1).collect(),
        acumuladores,
        brent: !op.sin_ciclos,
    };
    (plan, ins, outs)
}
