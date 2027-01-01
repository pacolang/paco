<p align="center">
  <a href="https://pacolang.org/"><img src="docs/assets/pacolang.svg" alt="Pacolang" width="166"></a>
</p>

<p align="center">
  <strong>Paco es un lenguaje de propósito general que compila a un único binario nativo.</strong>
</p>

<p align="center">
  <a href="https://github.com/pacolang/paco/releases"><img alt="Última versión, incluidas las candidatas a lanzamiento" src="https://img.shields.io/github/v/release/pacolang/paco?include_prereleases&amp;label=release&amp;color=476527&amp;labelColor=24292f"></a>
  <a href="https://github.com/pacolang/paco/actions/workflows/ci.yml?query=branch%3Amain"><img alt="CI de la rama main" src="https://img.shields.io/github/actions/workflow/status/pacolang/paco/ci.yml?branch=main&amp;label=CI&amp;labelColor=24292f"></a>
  <a href="#historial-de-estrellas"><img alt="Estrellas en GitHub" src="https://img.shields.io/github/stars/pacolang/paco?style=flat&amp;color=9c6200&amp;labelColor=24292f"></a>
  <a href="LICENSE"><img alt="Licencia" src="https://img.shields.io/github/license/pacolang/paco?color=38675b&amp;labelColor=24292f"></a>
</p>

<p align="center">
  <a href="#primeros-pasos">Primeros pasos</a> ·
  <a href="https://pacolang.org/">Sitio web</a> ·
  <a href="https://pacolang.org/docs/">Documentación</a> ·
  <a href="https://github.com/pacolang/examples">Ejemplos</a> ·
  <a href="CONTRIBUTING.md">Contribuir</a> ·
  <a href="docs/design/spec.md">Especificación</a> ·
  <a href="CHANGELOG.md">Novedades</a>
</p>

<p align="center"><a href="README.md">English</a> · <a href="README.pt-BR.md">Português</a> · <strong>Español</strong></p>

https://github.com/user-attachments/assets/0223c01c-d31e-4775-989f-f757ada706f9

## ¿Por qué Paco?

- **Memoria sin recolector de basura.** Las reglas de propiedad y préstamo permiten al compilador detectar si intentas leer un valor después de moverlo.
- **Errores explícitos.** El tipo de retorno `Result<T, E>` indica los dos resultados posibles. Usa `?` para propagar el error o `match` para manejarlo en ese punto.
- **Tareas concurrentes.** Inicia una tarea con `spawn` y [envía un mensaje](https://pacolang.org/#channels) por un canal tipado.
- **Dimensiones en el tipo.** Paco puede [detectar matrices con dimensiones incompatibles](https://pacolang.org/#shapes) antes de ejecutar el programa.

> La versión 0.1.0 de Paco es una candidata a lanzamiento. Pruébala y [cuenta lo que falle](https://github.com/pacolang/paco/issues): la versión final sale cuando no quede ningún error conocido.

## Primeros pasos

Instala Paco en Linux o macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.sh | sh
```

En Windows, en PowerShell:

```powershell
irm https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.ps1 | iex
```

El script verifica la descarga con `SHA256SUMS`, instala en `~/.paco` sin `sudo` y muestra la línea que añade Paco al `PATH`: abra una terminal nueva después de añadirla. A partir de la 0.1.0-rc.2, `paco update` instala las versiones nuevas sobre lo que instaló el script; una instalación manual se actualiza a mano. Para que el script modifique el `PATH`:

```sh
curl -fsSL https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.sh | sh -s -- --modify-path
```

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.ps1))) -ModifyPath
```

Para instalar una versión determinada:

```sh
curl -fsSL https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.sh | PACO_VERSION=v0.1.0-rc.1 sh
```

```powershell
$env:PACO_VERSION = 'v0.1.0-rc.1'
irm https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.ps1 | iex
Remove-Item Env:PACO_VERSION
```

<details>
<summary>Requisitos, archivos por plataforma e instalación manual</summary>

| Plataforma | Sufijo del archivo | Requisitos |
| --- | --- | --- |
| Linux x86-64 | `x86_64-unknown-linux-gnu.tar.gz` | glibc 2.34+ |
| Linux Arm64 | `aarch64-unknown-linux-gnu.tar.gz` | glibc 2.34+ |
| macOS Apple silicon | `aarch64-apple-darwin.tar.gz` | Herramientas de línea de comandos de Xcode |
| macOS Intel | `x86_64-apple-darwin.tar.gz` | macOS 11+, Herramientas de línea de comandos de Xcode |
| Windows x86-64 | `x86_64-pc-windows-msvc.zip` | Visual Studio Build Tools con la carga de trabajo Desarrollo para el escritorio con C++ y el SDK de Windows |

La distribución para Linux incluye el enlazador y los entornos de ejecución de ambas arquitecturas. En x86-64, usa `paco build --target aarch64-unknown-linux` para generar un binario para Arm64.

Para instalar a mano, [descarga Paco](https://pacolang.org/#install) para tu plataforma, verifica el archivo con `SHA256SUMS`, descomprímelo y añade el directorio `bin` al `PATH`. Conserva la estructura de los directorios extraídos.

[Todas las versiones y sumas de verificación](https://github.com/pacolang/paco/releases)

</details>

```sh
paco new hello
cd hello
paco run
```

Verás `Hello, world!`. El archivo `paco.mod` define el módulo y `main.paco` contiene tu primer programa. `paco build --release` escribe el ejecutable `hello` (`hello.exe` en Windows) junto a ellos.

## ¿De dónde sale el 14?

En el vídeo, cuatro tareas envían los cuadrados de 0, 1, 2 y 3. Sustituye el contenido de `hello/main.paco` por el siguiente programa.

```paco
module hello;

fn work(id: i64, tx: Arc<Sender<i64>>) {
    let _ = tx.get().send(id * id);
}

fn main() {
    let (tx, rx) = channel<i64>(capacity: 4);
    let tx = Arc::new(tx);
    for id in 0..4 {
        spawn work(id, tx.clone());
    }
    let mut sum = 0;
    for _ in 0..4 {
        sum += rx.recv().unwrap_or(0);
    }
    print(sum);
}
```

Vuelve a ejecutar `paco run` dentro de `hello`. Los mensajes pueden llegar en cualquier orden. La suma siempre es `0 + 1 + 4 + 9 = 14`.

`spawn` inicia cada tarea. Con `tx.clone()`, las tareas comparten el extremo de envío del canal. `rx.recv()` espera el siguiente resultado.

<details>
<summary>Reproduce el error de dimensiones del vídeo</summary>

Guarda este código en `shape.paco` fuera del directorio `hello`. Los dos números de `Grid` forman parte del tipo.

```paco
module shape;

struct Grid<const R: i64, const C: i64> {
    data: Vec<f32>,
}

fn project(x: &Grid<768, 3072>) -> i64 {
    x.data.len()
}

fn main() {
    let x = Grid<512, 3072> { data: Vec::new() };
    print(project(&x));
}
```

`paco check shape.paco` detecta la incompatibilidad antes de ejecutar el programa.

```text
error[PACO-E0336] shape.paco:13:11: shape mismatch: dimension 0 expected `768`, found `512` (expected `&Grid<768, 3072>`, found `&Grid<512, 3072>`)
```

En `main`, cambia `Grid<512, 3072>` por `Grid<768, 3072>` y repite la comprobación. Para entender el error, ejecuta `paco explain PACO-E0336`.

</details>

## Del código al binario

| Comando | Qué hace |
| --- | --- |
| `paco check main.paco` | Comprueba los tipos y los préstamos sin generar un binario |
| `paco fmt --write main.paco` | Formatea y guarda el archivo |
| `paco get` | Descarga las dependencias declaradas en `paco.mod` |
| `paco test` | Ejecuta las pruebas del proyecto |
| `paco explain PACO-E0336` | Explica la causa de un diagnóstico y cómo corregirlo |
| `paco run` | Compila con Cranelift y ejecuta el binario almacenado en caché |
| `paco build --release` | Genera un ejecutable nativo optimizado con LLVM en la distribución oficial |

<details>
<summary>Compilar Paco desde el código fuente</summary>

Instala [rustup](https://rustup.rs/) y las herramientas de compilación de C. El repositorio [fija la versión de Rust](rust-toolchain.toml). Para compilar solo con Cranelift, ejecuta estos comandos.

```sh
git clone https://github.com/pacolang/paco.git
cd paco
cargo build --release --manifest-path compiler/Cargo.toml -p paco-driver --no-default-features
```

Añade `compiler/target/release` al `PATH` y mantén `paco` y `paco-compile` juntos. Para habilitar el backend de optimización, instala [LLVM 18.1](compiler/paco-codegen-llvm/README.md) y omite `--no-default-features`. El [script de distribución](scripts/dist.sh) prepara la estructura de los paquetes de cada versión.

</details>

### Editores y agentes de IA

Un editor o agente puede usar el [código de diagnóstico](docs/diagnostics/README.md) y la ubicación en el archivo para encontrar un problema aunque cambie el texto del mensaje. Usa `paco check main.paco --json` para obtener [JSON Lines](AGENTS.md#diagnostic-contract).

`paco guide` muestra [cómo escribir Paco](docs/guide/overview.md) en la versión instalada, y `paco new` crea un `AGENTS.md` que lleva a tu agente de programación hasta él.

## Explora Paco

- [Ejecuta un servidor HTTP](tests/conformance/programs/http_server/input.paco) que inicia una tarea por conexión.
- [Sigue una multiplicación de matrices](https://github.com/pacolang/tensor/blob/main/src/tensor_matmul_test.paco) con un tamaño de lote dinámico y dimensiones de entrada y salida fijas.
- [Calcula una constante durante la compilación](tests/conformance/comptime/constant_every_command/input.paco) con la misma función que puedes llamar en tiempo de ejecución.

[Explora los ejemplos en la web](https://pacolang.org/#examples) · [Sigue el cálculo en tiempo de compilación](https://pacolang.org/#comptime)

| Área | Bibliotecas |
| --- | --- |
| Formatos de datos | [JSON](https://github.com/pacolang/json) · [TOML](https://github.com/pacolang/toml) |
| Web | [HTTP](https://github.com/pacolang/http) |
| Línea de comandos | [CLI](https://github.com/pacolang/cli) |
| Computación numérica | [Tensor](https://github.com/pacolang/tensor) · [Math](https://github.com/pacolang/math) |

La [guía del ecosistema](docs/ecosystem.md) explica cómo se versionan las bibliotecas por separado del compilador.

## Comunidad

<img align="right" width="112" alt="" src="docs/assets/paco-inspects.svg">

- [Informa de un fallo del compilador](https://github.com/pacolang/paco/issues/new?template=bug_report.yml) con el programa más pequeño que lo reproduzca, el comando y la salida de `paco --version`.
- [Propón un cambio de diseño](https://github.com/pacolang/paco/issues/new?template=design.yml) o consulta las [preguntas abiertas](context.md#open) y las [decisiones de diseño](https://github.com/pacolang/rfcs/blob/main/INDEX.md).

[Conoce a quienes contribuyen](https://github.com/pacolang/paco/graphs/contributors) · [Ver las issues abiertas](https://github.com/pacolang/paco/issues)

<br clear="right">

<details>
<summary>Desarrollo de Paco</summary>

El [compilador](compiler/) y el [entorno de ejecución](runtime/) están escritos en Rust. La [biblioteca estándar](stdlib/) está escrita en Paco. Consulta la [arquitectura del compilador](docs/compiler/architecture.md), el [ecosistema](docs/ecosystem.md) y la [hoja de ruta](docs/implementation/requirements.md).

Empieza con una [issue](https://github.com/pacolang/paco/issues). Lee [AGENTS.md](AGENTS.md), crea una rama desde `main` con el formato `<tipo>/<issue>` y sigue [Conventional Commits](https://www.conventionalcommits.org/). Vincula la issue al pull request.

</details>

## Historial de estrellas

<p align="center">
  <a href="https://www.star-history.com/?repos=pacolang%2Fpaco&amp;type=date&amp;legend=top-left">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=pacolang/paco&amp;type=date&amp;theme=dark&amp;legend=top-left">
      <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=pacolang/paco&amp;type=date&amp;legend=top-left">
      <img width="700" src="https://api.star-history.com/chart?repos=pacolang/paco&amp;type=date&amp;legend=top-left" alt="Evolución de las estrellas de pacolang/paco en GitHub">
    </picture>
  </a>
</p>

<p align="center"><a href="https://www.star-history.com/?repos=pacolang%2Fpaco&amp;type=date&amp;legend=top-left">Abrir el gráfico interactivo</a></p>

## Licencia

Paco se distribuye bajo la licencia [Apache 2.0](LICENSE). Tú eliges la licencia de los programas que crees con Paco.
