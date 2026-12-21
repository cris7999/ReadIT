# Calidad

ReadIT sigue el método *ub-mode*: primero que funcione (TDD), luego que esté
bien (CRAP, duplicación, mutación) y siempre en commits pequeños.

## Puerta de calidad (obligatoria, la ejecuta la CI)

```sh
bash scripts/check.sh
```

Comprueba el formato, `clippy` sin avisos y los tests, en Ubuntu y en Windows.

## Herramientas de "hacerlo bien"

| ub-mode | Herramienta | Comando | Estado |
|---|---|---|---|
| **mutator** | [`cargo-mutants`](https://mutants.rs) | `cargo mutants -p <crate> -j 2 --output /tmp/readit-mutants` | Instalada |
| cobertura | [`cargo-llvm-cov`](https://github.com/taiki-e/cargo-llvm-cov) | `cargo llvm-cov --workspace --summary-only` | Instalada |
| **crapper** | Cobertura por función × complejidad ciclomática; objetivo CRAP < 10 | — | Pendiente: se construye en M1, cuando haya funciones reales que medir |
| **dryer** | Detector de duplicados; eliminar lo que tenga similitud ≥ 0,8 | — | Pendiente: se elige en M1 |

Instalación local:

```sh
rustup component add llvm-tools-preview
cargo install --locked cargo-mutants cargo-llvm-cov
```

> **Importante (WSL + app de Claude):** ejecuta `cargo-mutants` siempre con
> `--output` fuera del repo. Mientras escribe `mutants.out/` dentro de
> `~/ReadIT`, la app pierde el acceso a `\\wsl.localhost\...` (error `EISDIR`)
> hasta que termina. Pasó tres veces seguidas el 2026-12-21.

Fórmula CRAP de una función con complejidad ciclomática `c` y cobertura `p`
(entre 0 y 1): `CRAP = c² · (1 − p)³ + c`.
