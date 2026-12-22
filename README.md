# ReadIT

Lector de PDF escrito desde cero en Rust, pensado para un rendimiento muy alto
en Windows y Linux.

> Estado: **M1 — hecho**. Lee la estructura de un PDF (`readit info`); todavía
> no dibuja páginas (eso llega en M2).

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

## Pendiente

- **PDF cifrados:** leerlos y descifrarlos (`/Encrypt`, con contraseña o con la
  contraseña vacía). Hoy `readit info` solo avisa de que el archivo está cifrado.

## Compilar

Requisitos: Rust estable (`rustup`).

```sh
cargo build --workspace
bash scripts/check.sh   # formato, clippy y tests: lo mismo que ejecuta la CI
```

## Uso

```sh
cargo run --release -p readit-cli -- info documento.pdf
```

```
PDF version:    1.5
Encrypted:      no
Pages:          19
Page size:      609.71 x 789.04 pt (215.1 x 278.4 mm)
Page rotation:  0
Creator:        LaTeX with hyperref
Producer:       pdfTeX-1.40.25
CreationDate:   2024-04-01 11:58:12 UTC
```

Lee tablas `xref` clásicas, *cross-reference streams* y *object streams*
(PDF 1.5+), archivos con actualizaciones incrementales e híbridos
(`/XRefStm`), y el filtro FlateDecode con predictores PNG. Si la `xref` está
rota, la reconstruye buscando los objetos por todo el archivo. Todavía no
descifra PDFs cifrados: lo indica y no muestra sus metadatos.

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
