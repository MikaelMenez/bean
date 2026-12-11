[← Anterior: Gerenciamento de JDK](./04-gerenciamento-jdk.md) | [Voltar ao Índice](../README.md) | [Próximo: Manifesto e Lockfile →](./06-manifesto-e-lockfile.md)

---

# 05. Ferramentas JVM

Além de JDKs, o ecossistema JVM conta com diversas linguagens que dependem de compiladores standalone. O subcomando `bean tools` gerencia essas ferramentas de forma isolada em `~/.bean/tools/`.

---

## Linguagens Suportadas

| Ferramenta | Exemplo de Instalação | Binário Principal |
| :--- | :--- | :--- |
| **Kotlin** | `bean tools install kotlin@2.0.20` | `kotlinc` |
| **Scala 3** | `bean tools install scala@3.5.1` | `scalac` |
| **Clojure** | `bean tools install clojure@1.12.0` | `clojure` |
| **Groovy** | `bean tools install groovy@4.0.23` | `groovyc` |

---

## Comandos Principais

```bash
# Instalar uma versão específica
bean tools install kotlin@2.0.20

# Listar ferramentas instaladas localmente
bean tools list

# Remover uma versão não utilizada
bean tools remove kotlin@1.9.25

# Exportar caminhos para o shell atual
eval "$(bean tools env)"
```

---

## Isolamento e Fixação por Projeto

Cada ferramenta é extraída em seu próprio diretório versionado dentro de `~/.bean/tools/<nome>@<versao>/`, evitando conflitos globais entre projetos diferentes.

No `Bean.toml`, você fixa a versão exata exigida pelo projeto na seção `[toolchain]`:

```toml
[toolchain]
jdk = "temurin@21"
kotlin = "2.0.20"
```

Durante o `bean build`, o `bean-builder` localiza o binário correspondente em `~/.bean/tools/` e o invoca diretamente sobre os arquivos-fonte do projeto, sem precisar modificar o `PATH` global do sistema.

---

[← Anterior: Gerenciamento de JDK](./04-gerenciamento-jdk.md) | [Voltar ao Índice](../README.md) | [Próximo: Manifesto e Lockfile →](./06-manifesto-e-lockfile.md)
