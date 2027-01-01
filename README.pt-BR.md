<p align="center">
  <a href="https://pacolang.org/"><img src="docs/assets/pacolang.svg" alt="Pacolang" width="166"></a>
</p>

<p align="center">
  <strong>Paco é uma linguagem de propósito geral que compila para um único binário nativo.</strong>
</p>

<p align="center">
  <a href="https://github.com/pacolang/paco/releases"><img alt="Versão mais recente, incluindo candidatas a lançamento" src="https://img.shields.io/github/v/release/pacolang/paco?include_prereleases&amp;label=release&amp;color=476527&amp;labelColor=24292f"></a>
  <a href="https://github.com/pacolang/paco/actions/workflows/ci.yml?query=branch%3Amain"><img alt="CI da branch main" src="https://img.shields.io/github/actions/workflow/status/pacolang/paco/ci.yml?branch=main&amp;label=CI&amp;labelColor=24292f"></a>
  <a href="#histórico-de-estrelas"><img alt="Estrelas no GitHub" src="https://img.shields.io/github/stars/pacolang/paco?style=flat&amp;color=9c6200&amp;labelColor=24292f"></a>
  <a href="LICENSE"><img alt="Licença" src="https://img.shields.io/github/license/pacolang/paco?color=38675b&amp;labelColor=24292f"></a>
</p>

<p align="center">
  <a href="#primeiros-passos">Primeiros passos</a> ·
  <a href="https://pacolang.org/">Site</a> ·
  <a href="https://pacolang.org/docs/">Documentação</a> ·
  <a href="https://github.com/pacolang/examples">Exemplos</a> ·
  <a href="CONTRIBUTING.md">Contribuir</a> ·
  <a href="docs/design/spec.md">Especificação</a> ·
  <a href="CHANGELOG.md">Novidades</a>
</p>

<p align="center"><a href="README.md">English</a> · <strong>Português</strong> · <a href="README.es.md">Español</a></p>

https://github.com/user-attachments/assets/0223c01c-d31e-4775-989f-f757ada706f9

## Por que Paco?

- **Memória sem coletor de lixo.** Com as regras de posse e empréstimo, o compilador detecta quando você tenta ler um valor depois de movê-lo.
- **Erros explícitos.** O retorno `Result<T, E>` indica os dois resultados possíveis. Use `?` para propagar o erro ou `match` para tratá-lo ali mesmo.
- **Tarefas concorrentes.** Inicie uma tarefa com `spawn` e [envie uma mensagem](https://pacolang.org/#channels) por um canal tipado.
- **Dimensões no tipo.** Paco pode [detectar matrizes com dimensões incompatíveis](https://pacolang.org/#shapes) antes de o programa rodar.

> A versão 0.1.0 da Paco é uma candidata a lançamento. Experimente e [conte o que quebrar](https://github.com/pacolang/paco/issues): a versão final sai quando não houver bug conhecido.

## Primeiros passos

Instale o Paco no Linux ou no macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.sh | sh
```

No Windows, no PowerShell:

```powershell
irm https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.ps1 | iex
```

O script confere o download com `SHA256SUMS`, instala em `~/.paco` sem `sudo` e mostra a linha que adiciona o Paco ao `PATH`: abra um terminal novo depois de adicionar. A partir da 0.1.0-rc.2, `paco update` instala as versões novas por cima do que o script instalou; uma instalação manual é atualizada à mão. Para o script alterar o `PATH`:

```sh
curl -fsSL https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.sh | sh -s -- --modify-path
```

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.ps1))) -ModifyPath
```

Para instalar uma versão específica:

```sh
curl -fsSL https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.sh | PACO_VERSION=v0.1.0-rc.1 sh
```

```powershell
$env:PACO_VERSION = 'v0.1.0-rc.1'
irm https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.ps1 | iex
Remove-Item Env:PACO_VERSION
```

<details>
<summary>Requisitos, arquivos por plataforma e instalação manual</summary>

| Plataforma | Final do nome do arquivo | Requisitos |
| --- | --- | --- |
| Linux x86-64 | `x86_64-unknown-linux-gnu.tar.gz` | glibc 2.34+ |
| Linux Arm64 | `aarch64-unknown-linux-gnu.tar.gz` | glibc 2.34+ |
| macOS Apple silicon | `aarch64-apple-darwin.tar.gz` | Ferramentas de linha de comando do Xcode |
| macOS Intel | `x86_64-apple-darwin.tar.gz` | macOS 11+, Ferramentas de linha de comando do Xcode |
| Windows x86-64 | `x86_64-pc-windows-msvc.zip` | Visual Studio Build Tools com a carga de trabalho Desenvolvimento para desktop com C++ e o Windows SDK |

A distribuição para Linux inclui o linker e os runtimes das duas arquiteturas. Em x86-64, use `paco build --target aarch64-unknown-linux` para gerar um binário para Arm64.

Para instalar à mão, [baixe o Paco](https://pacolang.org/#install) para a sua plataforma, confira o arquivo com `SHA256SUMS`, extraia o pacote e adicione a pasta `bin` ao `PATH`. Mantenha a estrutura das pastas extraídas.

[Todas as versões e somas de verificação](https://github.com/pacolang/paco/releases)

</details>

```sh
paco new hello
cd hello
paco run
```

Você verá `Hello, world!`. O arquivo `paco.mod` define o módulo e `main.paco` contém seu primeiro programa. `paco build --release` grava o executável `hello` (`hello.exe` no Windows) ao lado deles.

## De onde veio o 14?

No vídeo, quatro tarefas enviam os quadrados de 0, 1, 2 e 3. Substitua o conteúdo de `hello/main.paco` pelo programa abaixo.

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

Execute `paco run` de novo na pasta `hello`. As mensagens podem chegar em qualquer ordem. A soma é sempre `0 + 1 + 4 + 9 = 14`.

`spawn` inicia cada tarefa. Com `tx.clone()`, ela compartilha a ponta de envio do canal. `rx.recv()` aguarda o próximo resultado.

<details>
<summary>Reproduza o erro de dimensões do vídeo</summary>

Salve o código em `shape.paco` fora da pasta `hello`. Os dois números em `Grid` fazem parte do tipo.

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

`paco check shape.paco` detecta a incompatibilidade antes de o programa rodar.

```text
error[PACO-E0336] shape.paco:13:11: shape mismatch: dimension 0 expected `768`, found `512` (expected `&Grid<768, 3072>`, found `&Grid<512, 3072>`)
```

Em `main`, troque `Grid<512, 3072>` por `Grid<768, 3072>` e repita a verificação. Para entender o erro, execute `paco explain PACO-E0336`.

</details>

## Do código ao binário

| Comando | O que faz |
| --- | --- |
| `paco check main.paco` | Verifica tipos e empréstimos sem gerar um binário |
| `paco fmt --write main.paco` | Formata e salva o arquivo |
| `paco get` | Baixa as dependências declaradas em `paco.mod` |
| `paco test` | Executa os testes do projeto |
| `paco explain PACO-E0336` | Explica a causa de um diagnóstico e como corrigi-lo |
| `paco run` | Compila com Cranelift e executa o binário em cache |
| `paco build --release` | Gera um executável nativo otimizado com LLVM na distribuição oficial |

<details>
<summary>Compilar o Paco a partir do código-fonte</summary>

Instale o [rustup](https://rustup.rs/) e as ferramentas de compilação de C. O repositório [define a versão do Rust](rust-toolchain.toml). Para compilar apenas com Cranelift, use os comandos abaixo.

```sh
git clone https://github.com/pacolang/paco.git
cd paco
cargo build --release --manifest-path compiler/Cargo.toml -p paco-driver --no-default-features
```

Adicione `compiler/target/release` ao `PATH` e mantenha `paco` e `paco-compile` juntos. Para habilitar o backend de otimização, instale o [LLVM 18.1](compiler/paco-codegen-llvm/README.md) e remova `--no-default-features`. O [script de distribuição](scripts/dist.sh) monta a estrutura dos pacotes de lançamento.

</details>

### Editores e agentes de IA

Um editor ou agente pode usar o [código do diagnóstico](docs/diagnostics/README.md) e a posição no arquivo para localizar um problema mesmo que o texto da mensagem mude. Use `paco check main.paco --json` para obter [JSON Lines](AGENTS.md#diagnostic-contract).

`paco guide` mostra [como escrever Paco](docs/guide/overview.md) na versão instalada, e `paco new` cria um `AGENTS.md` que leva o seu agente de programação até ele.

## Explore o Paco

- [Execute um servidor HTTP](tests/conformance/programs/http_server/input.paco) que inicia uma tarefa por conexão.
- [Acompanhe uma multiplicação de matrizes](https://github.com/pacolang/tensor/blob/main/src/tensor_matmul_test.paco) com tamanho de lote dinâmico e dimensões fixas de entrada e saída.
- [Calcule uma constante durante a compilação](tests/conformance/comptime/constant_every_command/input.paco) com a mesma função que você pode chamar em tempo de execução.

[Explore os exemplos no site](https://pacolang.org/#examples) · [Acompanhe o cálculo em tempo de compilação](https://pacolang.org/#comptime)

| Área | Bibliotecas |
| --- | --- |
| Formatos de dados | [JSON](https://github.com/pacolang/json) · [TOML](https://github.com/pacolang/toml) |
| Web | [HTTP](https://github.com/pacolang/http) |
| Linha de comando | [CLI](https://github.com/pacolang/cli) |
| Computação numérica | [Tensor](https://github.com/pacolang/tensor) · [Math](https://github.com/pacolang/math) |

O [guia do ecossistema](docs/ecosystem.md) explica como as bibliotecas são versionadas separadamente do compilador.

## Comunidade

<img align="right" width="112" alt="" src="docs/assets/paco-inspects.svg">

- [Relate um bug do compilador](https://github.com/pacolang/paco/issues/new?template=bug_report.yml) com o menor programa que reproduz o problema, o comando usado e a saída de `paco --version`.
- [Proponha uma mudança na linguagem](https://github.com/pacolang/paco/issues/new?template=design.yml) ou consulte as [questões em aberto](context.md#open) e as [decisões de projeto](https://github.com/pacolang/rfcs/blob/main/INDEX.md).

[Conheça quem contribui](https://github.com/pacolang/paco/graphs/contributors) · [Veja as issues abertas](https://github.com/pacolang/paco/issues)

<br clear="right">

<details>
<summary>Desenvolvimento do Paco</summary>

O [compilador](compiler/) e o [runtime](runtime/) são escritos em Rust. A [biblioteca padrão](stdlib/) é escrita em Paco. Consulte a [arquitetura do compilador](docs/compiler/architecture.md), o [ecossistema](docs/ecosystem.md) e o [roteiro de implementação](docs/implementation/requirements.md).

Comece por uma [issue](https://github.com/pacolang/paco/issues). Leia [AGENTS.md](AGENTS.md), crie uma branch a partir de `main` no formato `<tipo>/<issue>` e siga o padrão [Conventional Commits](https://www.conventionalcommits.org/). Vincule a issue ao pull request.

</details>

## Histórico de estrelas

<p align="center">
  <a href="https://www.star-history.com/?repos=pacolang%2Fpaco&amp;type=date&amp;legend=top-left">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=pacolang/paco&amp;type=date&amp;theme=dark&amp;legend=top-left">
      <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=pacolang/paco&amp;type=date&amp;legend=top-left">
      <img width="700" src="https://api.star-history.com/chart?repos=pacolang/paco&amp;type=date&amp;legend=top-left" alt="Evolução das estrelas de pacolang/paco no GitHub">
    </picture>
  </a>
</p>

<p align="center"><a href="https://www.star-history.com/?repos=pacolang%2Fpaco&amp;type=date&amp;legend=top-left">Abrir o gráfico interativo</a></p>

## Licença

Paco usa a licença [Apache 2.0](LICENSE). Você escolhe a licença dos programas que criar com Paco.
