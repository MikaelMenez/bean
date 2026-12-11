# Contribuindo para o `bean`

Obrigado pelo interesse em contribuir para o **`bean`**! Este guia descreve a estrutura do repositório, como configurar o ambiente de desenvolvimento, os padrões de código e o fluxo de Pull Requests.

---

## Estrutura do Cargo Workspace

O `bean` é organizado como um Cargo Workspace em Rust com cinco crates principais, cada um com responsabilidade bem definida:

```text
bean/
├── Cargo.toml                  # Manifesto do workspace
├── crates/
│   ├── bean-cli/               # Interface de linha de comando (clap), subcomandos e formatação de saída
│   ├── bean-core/              # Esquema do Bean.toml, detecção de plataforma em runtime e abstrações de FS
│   ├── bean-tools/             # Integração com Foojay Disco API e providers de compiladores (Kotlin, Scala, etc.)
│   ├── bean-deps/              # Parser de .pom, resolução transitiva nearest-wins, cache global e Bean.lock
│   └── bean-builder/           # Engine de compilação incremental, merge de Fat JAR e runner de processos JVM
└── docs/                       # Documentação oficial em Markdown
```

---

## Configurando o Ambiente Local

### Pré-requisitos

- **Rust** (MSRV: `1.80+`, recomendado `stable` mais recente via [rustup](https://rustup.rs/))
- **Git**

### Compilando e Executando Testes

Clone o repositório e compile o workspace completo:

```bash
git clone https://github.com/mikaelmenezes/bean.git
cd bean
cargo build
```

Para executar a suíte de testes unitários e de integração de todos os crates:

```bash
cargo test --workspace
```

Para rodar o binário em desenvolvimento diretamente:

```bash
cargo run --bin bean -- --help
```

Antes de abrir um Pull Request, garanta que a formatação e os lints passam sem avisos:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

---

## Requisitos de Compatibilidade Multiplataforma

O `bean` oferece suporte nativo de primeira classe para **Linux**, **macOS** e **Windows**. Todo código adicionado ao workspace deve respeitar as seguintes regras:

1. **Não use APIs exclusivas de Unix sem `#[cfg(...)]`:** Operações com `std::os::unix` (como permissões POSIX ou symlinks) devem sempre ter implementação alternativa para `#[cfg(windows)]` (por exemplo, NTFS Junctions) em `bean-core`.
2. **Caminhos de arquivo:** Utilize `std::path::Path` e `PathBuf` em vez de concatenar strings com `/` ou `\`.
3. **Variáveis de ambiente e `PATH`:** Use `std::env::split_paths` e `std::env::join_paths` para manipular listas de diretórios no `PATH` ou `CLASSPATH`.
4. **Detecção de runtime no Linux:** O binário oficial do Linux é compilado com `musl` estático, mas as JDKs baixadas precisam corresponder à `libc` do host (`glibc` ou `musl`). Nunca assuma que a `libc` do binário é a mesma do sistema operacional hospedeiro.

---

## Padrão de Commits

Adotamos o padrão [Conventional Commits](https://www.conventionalcommits.org/) para manter o histórico legível e automatizar changelogs:

- `feat(escopo): descrição curta` — Nova funcionalidade (ex: `feat(deps): add BOM import resolution`)
- `fix(escopo): descrição curta` — Correção de bug (ex: `fix(cli): handle spaces in Windows JAVA_HOME`)
- `docs: descrição curta` — Alterações apenas na documentação
- `refactor(escopo): descrição curta` — Refatoração sem mudança de comportamento
- `test(escopo): descrição curta` — Adição ou correção de testes
- `chore: descrição curta` — Tarefas de manutenção, CI ou dependências

---

## Fluxo de Pull Requests

1. Faça um **fork** do repositório e crie uma branch a partir da `main` (`git checkout -b feat/minha-feature`).
2. Implemente suas alterações acompanhadas de testes unitários ou de integração.
3. Verifique `cargo test --workspace`, `cargo fmt` e `cargo clippy`.
4. Abra o Pull Request descrevendo **o que** foi alterado e **por quê**, referenciando issues relacionadas quando aplicável.

---

## Licença

Ao contribuir para o `bean`, você concorda que suas contribuições serão licenciadas sob a [Licença MIT](./LICENSE).
