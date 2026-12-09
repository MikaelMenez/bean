# Contribuindo para o Bean

Obrigado pelo interesse em contribuir com o **`bean`**! Este guia descreve como organizar seu ambiente de desenvolvimento, executar os testes e manter a compatibilidade multiplataforma (**Linux**, **macOS** e **Windows**).

---

## Estrutura do Projeto em Rust

O `bean` é construído em **Rust (Edition 2024)** como um crate único modularizado em `src/`, separando claramente cada domínio funcional:

```text
src/
├── main.rs            # Ponto de entrada assíncrono (tokio) e roteamento de comandos
├── cli.rs             # Definição de subcomandos e argumentos via clap (derive)
├── config.rs          # Resolução de caminhos (~/.bean/ / %USERPROFILE%\.bean\) e config.toml
├── platform.rs        # Detecção de SO, arquitetura e libc (glibc vs musl) em runtime
├── fs_util.rs         # Downloads com streaming/SHA-256, extração atômica e symlinks/junctions
├── error.rs           # Erros de domínio estruturados com thiserror
├── self_update.rs     # Autoatualização do binário via GitHub Releases
├── project/           # Esquema estrito do Bean.toml e scaffolding (bean new / bean init)
├── jdk/               # Cliente Foojay Disco API e gerenciamento de JDKs (bean jdk)
├── tools/             # Provedores para Kotlin, Scala, Clojure e Groovy (bean tools)
├── deps/              # Parser .pom, resolvedor Nearest-Wins, cache global e Bean.lock
└── builder/           # Build incremental, pipeline poliglota, Fat JAR e runners (build/run/exec/test)
```

---

## Compilando e Testando Localmente

### Pré-requisitos

- Toolchain Rust estável (1.85+ recomendado para Edition 2024): instale via [rustup](https://rustup.rs/).
- Não é necessário OpenSSL nem bibliotecas C externas: todas as conexões HTTPS usam `rustls-tls`.

### Comandos Principais

```bash
# Compila em modo debug
cargo build

# Executa toda a suíte de testes unitários e de integração offline
cargo test

# Gera binário otimizado de release
cargo build --release
```

> [!TIP]
> Os testes em `src/deps/`, `src/jdk/`, `src/tools/` e `src/builder/` utilizam diretórios temporários (`tempfile`) e caches simulados para rodar rapidamente sem depender de acesso à rede.

---

## Diretrizes de Compatibilidade Multiplataforma

Como o `bean` oferece suporte nativo a **Linux**, **macOS** e **Windows**, toda contribuição deve respeitar as seguintes regras:

1. **Caminhos agnósticos de SO:** Use sempre `std::path::{Path, PathBuf}` e `.join(...)`. Nunca concatene caminhos com `/` ou `\` manualmente em operações de sistema de arquivos (exceto ao normalizar entradas internas de arquivos `.zip`/`.jar`, que devem sempre usar `/`).
2. **Classpath e `PATH`:** Utilize `std::env::join_paths` (que aplica `:` no Unix e `;` no Windows) para construir `-cp` e variáveis de ambiente.
3. **Abstrações específicas de plataforma:** Não utilize APIs exclusivas de Unix (`std::os::unix::*`) ou Windows (`std::os::windows::*`) sem isolá-las atrás de `#[cfg(unix)]` / `#[cfg(windows)]`.
4. **Links de diretório:** Para `~/.bean/current` e links de ferramentas, utilize os helpers de `src/fs_util.rs` (`create_dir_link` / `remove_dir_link`), que empregam symlinks no Unix e NTFS Junctions no Windows (sem exigir privilégios de Administrador).
5. **Escrita atômica e bloqueio de arquivos:** Escreva arquivos de cache, lockfiles e manifests em arquivos temporários no mesmo diretório antes de chamar `rename`. Abra arquivos `.jar` em cache em modo somente leitura para evitar *file locks* no Windows.

---

## Padrão de Commits e Fluxo de Pull Request

Recomendamos seguir o formato **Conventional Commits** para manter o histórico legível:

- `feat(deps): ...` — novas funcionalidades
- `fix(builder): ...` — correções de bugs
- `docs: ...` — melhorias na documentação
- `refactor(jdk): ...` — refatorações sem alteração de comportamento
- `test: ...` — adição ou ajuste de testes

### Checklist antes de abrir um PR

1. Garanta que `cargo test` passe integralmente sem novos warnings.
2. Verifique se novos subcomandos ou flags estão documentados em `README.md` e nos guias em `docs/`.
3. Descreva claramente o problema resolvido e os cenários testados na descrição do Pull Request.
