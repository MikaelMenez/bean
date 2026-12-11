# bean

**Um gerenciador unificado de toolchains e ferramenta de build para o ecossistema JVM, escrito em Rust.**

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
[![Platforms](https://img.shields.io/badge/Platforms-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey.svg)](#quickstart-em-30-segundos)
[![Built with Rust](https://img.shields.io/badge/Built%20with-Rust-orange.svg)](https://www.rust-lang.org/)

O `bean` substitui a combinação fragmentada de **SDKMAN! + Maven/Gradle + scripts de shell** por um único binário estático, rápido e determinístico, com suporte nativo para **Linux**, **macOS** e **Windows**.

---

## Por que o `bean`?

| Aspecto | Abordagem Tradicional (SDKMAN! + Maven/Gradle) | Abordagem Unificada (`bean`) |
| :--- | :--- | :--- |
| **Instalação e Runtime** | Requer `bash`, `curl`, `zip`, `unzip` e uma JVM pré-instalada para rodar o build | **Binário único estático** em Rust, sem dependências externas |
| **Suporte a Windows** | SDKMAN! exige WSL, Git Bash ou Cygwin | **Nativo no Windows** (PowerShell, CMD e NTFS Junctions sem privilégio de admin) |
| **Manifesto do Projeto** | XML verboso (`pom.xml`) ou DSLs imperativas (`build.gradle.kts`) | **`Bean.toml`** declarativo, limpo e legível |
| **Reprodutibilidade** | Versões transitivas podem variar entre máquinas | **`Bean.lock`** determinístico com hashes e resolução *nearest-wins* |
| **Cache de Dependências** | Repositórios locais isolados ou caches pesados por wrapper | **Cache global deduplicado** em `~/.bean/cache/` |
| **Toolchains Poliglotas** | Plugins complexos para Kotlin, Scala, Clojure ou Groovy | **`bean tools`** gerencia compiladores standalone com isolamento por projeto |

---

## Quickstart em 30 segundos

### Linux e macOS

```bash
curl -fsSL https://raw.githubusercontent.com/mikaelmenezes/bean/master/install.sh | sh
```

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/mikaelmenezes/bean/master/install.ps1 | iex
```

Após instalar, crie e execute seu primeiro projeto:

```bash
bean jdk install temurin@21
bean new meu-app --lang java
cd meu-app
bean run
```

Ou migre um projeto Maven/Gradle existente em segundos:

```bash
cd meu-projeto-maven-ou-gradle
bean import
bean run
```

---

## Índice da Documentação (`docs/`)

| Módulo | Descrição |
| :--- | :--- |
| [01. Instalação e Configuração](./docs/01-instalacao.md) | Instalação automática, binários pré-compilados, verificação SHA-256, configuração de `PATH` e `bean self-update` |
| [02. Guia Passo a Passo](./docs/02-guia-passo-a-passo.md) | Simulação prática completa: da instalação da JDK e Kotlin até o Fat JAR e `bean exec` |
| [03. Arquitetura Interna](./docs/03-arquitetura.md) | Cargo Workspace (`bean-cli`, `bean-core`, `bean-tools`, `bean-deps`, `bean-builder`), layout `~/.bean/` e decisões multiplataforma |
| [04. Gerenciamento de JDK](./docs/04-gerenciamento-jdk.md) | Uso completo do `bean jdk`, Foojay Disco API, `--javafx` e ordem de precedência |
| [05. Ferramentas JVM](./docs/05-ferramentas-jvm.md) | Gerenciamento de compiladores Kotlin, Scala 3, Clojure e Groovy via `bean tools` |
| [06. Manifesto e Lockfile](./docs/06-manifesto-e-lockfile.md) | Referência completa do `Bean.toml`, resolução de conflitos no `Bean.lock`, BOMs e `--locked` |
| [07. Build e Execução](./docs/07-build-e-execucao.md) | Pipeline incremental, compilação poliglota, Fat JAR, `bean run`, `bean exec`, `bean test` e `bean clean` |
| [08. Migração Maven e Gradle](./docs/08-migracao-maven-gradle.md) | Migração automática de projetos Maven (`pom.xml`) e Gradle (`build.gradle` / `build.gradle.kts`) via `bean import` |

---

## Licença

Distribuído sob a licença MIT. Veja [LICENSE](./LICENSE) para mais informações.
