# ReadIT

Lector de PDF escrito desde cero en Rust, pensado para un rendimiento muy alto
en Windows y Linux.

> Estado: **M0 — preparación**. Todavía no abre PDFs.

## Arquitectura

| Crate | Qué hace |
|---|---|
| `crates/readit-core` | El PDF en sí: lexer, objetos, tabla `xref`, streams y filtros. No sabe nada de ventanas ni gráficos. |
| `crates/readit-render` | Interpreta el contenido de las páginas, genera una lista de dibujo y la rasteriza a través de un *trait* intercambiable. |
| `crates/readit-cli` | Herramienta de terminal `readit`: información, volcado de objetos, página → PNG. |
| `crates/readit-app` | El visor de escritorio (egui + wgpu). |

Escribimos nosotros el análisis del PDF y el intérprete de páginas. Para
rasterizar, leer fuentes y decodificar imágenes usamos crates especializados,
detrás de interfaces que permiten sustituirlos.

## Hitos

| Hito | Objetivo |
|---|---|
| M0 | Preparación: workspace, CI, licencia, herramientas de calidad |
| M1 | Leer la estructura de un PDF (`readit info`) |
| M2 | Trazados y rellenos rasterizados a PNG |
| M3 | Ventana con egui: desplazamiento y zoom |
| M4 | Texto y fuentes incrustadas |
| M5 | Imágenes |
| M6 | Rendimiento: paralelismo, mosaicos, caché, benchmarks |

## Compilar

Requisitos: Rust estable (`rustup`).

```sh
cargo build --workspace
bash scripts/check.sh   # formato, clippy y tests: lo mismo que ejecuta la CI
```

## Documentación

- [Glosario del dominio](docs/GLOSSARY.md)
- [Calidad: puerta de la CI y herramientas](docs/QUALITY.md)

## Licencia

Doble licencia, a tu elección:

- MIT ([LICENSE-MIT](LICENSE-MIT))
- Apache 2.0 ([LICENSE-APACHE](LICENSE-APACHE))

Salvo que indiques lo contrario, cualquier contribución que envíes para su
inclusión en este proyecto tendrá esa misma doble licencia, sin términos
adicionales.
