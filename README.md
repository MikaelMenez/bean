# Bean

**Gerenciador unificado de toolchains e ferramenta de build de alta performance para o ecossistema JVM, escrito em Rust.**

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
[![Platforms: Linux | macOS | Windows](https://img.shields.io/badge/Platforms-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey.svg)](#quickstart-em-30-segundos)
[![Built with Rust](https://img.shields.io/badge/Built%20with-Rust-orange.svg)](https://www.rust-lang.org/)

O **`bean`** reúne em um único binário nativo e estático (inspirado em ferramentas modernas como `uv` e `cargo`) tudo o que um projeto JVM precisa: gerenciamento isolado de JDKs (`bean jdk`), compiladores standalone (`bean tools`), resolução determinística de dependências Maven com lockfile (`bean add` / `Bean.lock`) e pipeline incremental de build, execução, testes e empacotamento Fat JAR (`bean build`, `bean run`, `bean exec`, `bean test`).

---

## Por que o `bean`?

| Aspecto | Abordagem Tradicional (SDKMAN! + Maven/Gradle) | Abordagem Unificada com `bean` |
| :--- | :--- | :--- |
| **Instalação e Runtime** | Requer scripts Bash, uma JVM pré-instalada e wrappers por projeto | Binário único nativo em Rust (estático com `musl` no Linux) — zero dependências prévias |
| **Gerenciamento de JDK** | Ferramenta separada (`sdkman`) e variáveis manuais no Windows | Integrado nativamente (`bean jdk install temurin@21`) via Foojay Disco API |
| **Linguagens JVM** | Plugins complexos em XML/Groovy/Kotlin DSL para combinar linguagens | Suporte embutido a **Java**, **Kotlin**, **Scala 3**, **Clojure** e **Groovy** |
| **Manifesto e Lockfile** | `pom.xml` verboso ou `build.gradle` imperativo; sem lockfile padrão no Maven | **`Bean.toml`** declarativo e **`Bean.lock`** portátil com verificação SHA-256 |
| **Cache de Artefatos** | Caches separados e sem deduplicação padronizada entre ferramentas | Cache global deduplicado em `~/.bean/cache/` com lookup $O(1)$ e gravação atômica |
| **Suporte a Windows** | Depende de WSL/Git Bash para ferramentas Unix | Nativo no Windows, Linux e macOS (NTFS Junctions sem admin, `@argfiles` e `.exe`/`.bat`) |

---

## Quickstart em 30 Segundos

### Linux e macOS

```sh
curl -fsSL https://raw.githubusercontent.com/MikaelMenez/bean/master/install.sh | sh
```

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/MikaelMenez/bean/master/install.ps1 | iex
```

Depois de instalar, inicialize uma JDK e crie seu primeiro projeto:

```sh
bean jdk install temurin@21
bean new meu-app --lang java --group com.exemplo
cd meu-app
bean run
```

---

## Documentação (`docs/`)

Toda a documentação foi organizada em módulos independentes para leitura direta no GitHub:

| Guia | Descrição |
| :--- | :--- |
| [01 — Instalação e Configuração](./docs/01-instalacao.md) | Instaladores one-liner, download manual via GitHub Releases, validação SHA-256, `PATH` e `bean self-update`. |
| [02 — Guia Passo a Passo](./docs/02-guia-passo-a-passo.md) | Simulação guiada completa do projeto `api-pedidos`: da instalação da JDK/Kotlin até o Fat JAR e `bean exec`. |
| [03 — Arquitetura Interna](./docs/03-arquitetura.md) | Organização dos módulos em Rust, layout de `~/.bean/` e `target/`, e decisões multiplataforma. |
| [04 — Gerenciamento de JDKs](./docs/04-gerenciamento-jdk.md) | Uso detalhado do `bean jdk`, Foojay Disco API, variantes `--javafx` e precedência de resolução. |
| [05 — Ferramentas e Compiladores JVM](./docs/05-ferramentas-jvm.md) | Instalação e fixação por projeto de Kotlin, Scala 3, Clojure e Groovy com `bean tools`. |
| [06 — Manifesto (`Bean.toml`) e `Bean.lock`](./docs/06-manifesto-e-lockfile.md) | Referência completa das seções do manifesto, resolvedor Maven *Nearest-Wins*, BOMs e `--locked`. |
| [07 — Build, Execução e Testes](./docs/07-build-e-execucao.md) | Compilação incremental, pipeline poliglota, Fat JAR, `bean run`, `bean exec`, `bean test` e `bean clean`. |

---

## Contribuindo e Licença

- Veja [CONTRIBUTING.md](./CONTRIBUTING.md) para instruções de compilação, testes e diretrizes multiplataforma.
- Distribuído sob a licença **MIT** — veja [LICENSE](./LICENSE).
