[← Anterior: Guia Passo a Passo](./02-guia-passo-a-passo.md) | [Voltar ao Índice](../README.md) | [Próximo: Gerenciamento de JDK →](./04-gerenciamento-jdk.md)

---

# 03. Arquitetura Interna

O `bean` é estruturado como um **Cargo Workspace** modular em Rust, separando interface de usuário, regras de plataforma, gerenciamento de toolchains, resolução de dependências e engine de build.

---

## Diagrama do Cargo Workspace

```mermaid
flowchart TD
    CLI["bean-cli\n(clap, UI de terminal, subcomandos)"]
    CORE["bean-core\n(Bean.toml, detecção de plataforma, FS multiplataforma)"]
    TOOLS["bean-tools\n(Foojay Disco API, Kotlin, Scala 3, Clojure, Groovy)"]
    DEPS["bean-deps\n(Parser .pom, nearest-wins, ~/.bean/cache/, Bean.lock)"]
    BUILDER["bean-builder\n(Build incremental, Fat JAR, runner JVM)"]

    CLI --> CORE
    CLI --> TOOLS
    CLI --> DEPS
    CLI --> BUILDER
    TOOLS --> CORE
    DEPS --> CORE
    BUILDER --> CORE
    BUILDER --> DEPS
    BUILDER --> TOOLS
```

### Responsabilidade de Cada Crate

- **`bean-cli`**: Ponto de entrada do binário. Faz o parsing de argumentos com `clap`, formata barras de progresso e mensagens de erro legíveis, e despacha os subcomandos.
- **`bean-core`**: Define o esquema do `Bean.toml`, resolve caminhos globais (`~/.bean/`) e abstrai diferenças entre Linux, macOS e Windows (como symlinks vs. NTFS Junctions e detecção de `libc` em runtime).
- **`bean-tools`**: Comunica-se com a **Foojay Disco API** para descoberta e download de JDKs, além de gerenciar os providers de compiladores standalone (`kotlinc`, `scalac`, `clojure`, `groovyc`).
- **`bean-deps`**: Implementa um parser rápido de arquivos `.pom` do Maven, executa a resolução transitiva com estratégia *nearest-wins*, gerencia o cache global deduplicado e lê/grava o `Bean.lock`.
- **`bean-builder`**: Orquestra o pipeline de compilação incremental, invoca os compiladores na ordem correta, faz o merge de classes e recursos no Fat JAR e executa processos JVM (`bean run`, `bean exec`, `bean test`).

---

## Layout de Diretórios

### Pasta Global (`~/.bean/`)

```text
~/.bean/
├── bin/
│   └── bean                    # Binário estático do CLI
├── jdks/
│   ├── temurin@21.0.5+11/      # JDK instalada
│   └── graalvm@21.0.2/
├── tools/
│   ├── kotlin@2.0.20/          # Compilador standalone isolado
│   └── scala@3.5.1/
├── cache/
│   ├── jars/                   # JARs deduplicados por coordenada e hash
│   └── poms/                   # Metadados .pom em cache
└── current -> jdks/temurin@21.0.5+11   # Symlink (Unix) ou NTFS Junction (Windows)
```

### Pasta Local do Projeto (`target/`)

```text
target/
├── classes/                    # Bytecode compilado (main)
├── test-classes/               # Bytecode compilado (test)
├── .bean-build-state.json      # Estado incremental (timestamps e hashes)
└── meu-app-0.1.0-all.jar       # Fat JAR gerado por `bean build --release`
```

---

## Decisões de Engenharia Multiplataforma

### 1. Binário estático `musl` vs. detecção de `glibc`/`musl` no Linux

O binário do `bean` para Linux é compilado estaticamente com **`musl`** para rodar em qualquer distribuição sem depender de bibliotecas do sistema. Porém, uma JDK baixada para `musl` não funciona de forma ideal em sistemas `glibc` (e vice-versa). Por isso, o `bean-core` inspeciona o ambiente **em runtime** (verificando `/lib/ld-musl-*` ou `ldd`) para baixar a variante correta da JDK para o host.

### 2. NTFS Junctions sem privilégio de administrador no Windows

No Windows, criar symlinks tradicionais exige privilégio de Administrador ou Modo Desenvolvedor ativado. Para manter a experiência sem fricção, o `bean-core` utiliza **NTFS Junctions** para apontar `~/.bean/current` para a JDK ativa, funcionando para qualquer usuário padrão.

### 3. Normalização de `Contents/Home` no macOS

Distribuições de JDK no macOS frequentemente empacotam a estrutura real dentro de `Contents/Home/`. O `bean-tools` detecta e normaliza esse caminho automaticamente durante a extração, garantindo que `JAVA_HOME` aponte diretamente para o diretório que contém `bin/java`.

---

[← Anterior: Guia Passo a Passo](./02-guia-passo-a-passo.md) | [Voltar ao Índice](../README.md) | [Próximo: Gerenciamento de JDK →](./04-gerenciamento-jdk.md)
