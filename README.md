# PDFinitivo

Un motor que dibuja PDF, escrito desde cero en Rust. No usa MuPDF, PDFium ni ninguna otra librería: la descompresión, las fuentes, las funciones PostScript y el rasterizador están en este repo.

Lo hicimos para la [PDF arena](https://github.com/devruso-php-caca/pdf-arena), una competición de lectores de PDFs hechos por autistas de X tech España. Los PDF de prueba son válidos pero absurdos: un millón de páginas, 36 millones de triángulos, una imagen de 46.341 × 46.341 píxeles.

## Uso

Hace falta Rust.

```sh
cargo build --release
./target/release/pdfinitivo-arena documento.pdf 1000 salida 1 2
```

Eso dibuja las páginas 1 y 2 con el lado mayor a 1000 píxeles y las guarda en `salida_p1.ppm` y `salida_p2.ppm`.

Usa todos los núcleos. Para limitarlo, pon el número de hilos en la variable `PDFINITIVO_HILOS`.

## Qué tal va

Lo que tarda en dibujar cada página de la arena a 1000 píxeles, en un Ryzen 7 9800X3D:

| PDF | Tiempo | Memoria | Error |
|---|---:|---:|---:|
| fractal | 0,03 s | 73 MB |  |
| gigapixel | 0,98 s | 664 MB |  |
| abismo | 0,87 s | 1492 MB |  |
| malla | 0,19 s | 382 MB |  |
| infinito, página 1 | 0,02 s | 141 MB |  |
| infinito, página 982.335 | 0,31 s | 717 MB |  |
| infinito, página 999.999 | 0,31 s | 702 MB |  |
| babel, página 1 | 0,01 s | 30 MB | 0,32 |
| babel, página 2 | 0,02 s | 36 MB | 0,76 |
| oraculo | 0,07 s | 37 MB | 0,04 |
| firmamento | 0,16 s | 38 MB | 0,01 |
| enigma | 1,76 s | 161 MB | 0,00 |
| guiones | 0,01 s | 24 MB | 0,32 |
| ovillo | 1,97 s | 410 MB | 6,40 |
| cebolla | 0,63 s | 312 MB | 0,31 |
| helipuerto | 2,03 s | 753 MB | 0,00 |

El error es la diferencia media por píxel, de 0 a 255, con la solución que calcula la propia arena. Solo existe para los PDF que traen solución. Las medidas son nuestras, no de la arena.

## Qué no hace

- Imágenes JPEG 2000, JBIG2 y JPEG progresivo: salen como un rectángulo gris.
- PDF cifrados: no los abre.
- Anotaciones y formularios: no los dibuja.
- Mac: compila, pero todavía no lo hemos ejecutado en uno. En Windows y en Linux sí, también con procesador ARM.

Para leer PDF normales, hoy te irá mejor cualquier otro lector.

## Licencia

MIT. Las fuentes y tablas de terceros tienen la suya, en [LICENCIAS.txt](pdfinitivo-fuentes/datos/LICENCIAS.txt).
