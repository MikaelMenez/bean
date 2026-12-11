[← Anterior: Manifesto e Lockfile](./06-manifesto-e-lockfile.md) | [Voltar ao Índice](../README.md)

---

# 07. Build e Execução

O `bean-builder` orquestra a compilação incremental, o empacotamento de artefatos e a execução isolada de processos JVM.

---

## Pipeline de Build

```mermaid
flowchart LR
    A["Bean.toml + Bean.lock"] --> B["Resolução de Cache\n(~/.bean/cache/)"]
    B --> C["Verificação Incremental\n(target/.bean-build-state.json)"]
    C --> D["Compilação Poliglota\n(kotlinc/scalac/groovyc -> javac)"]
    D --> E["Empacotamento Fat JAR\n(--release)"]
```

### Rastreamento Incremental (`target/.bean-build-state.json`)

A cada execução de `bean build`, o `bean-builder` registra os timestamps e hashes dos arquivos-fonte em `target/.bean-build-state.json`. Em builds subsequentes, apenas os arquivos modificados (e seus dependentes diretos) são recompilados.

### Compilação Híbrida (Projetos Poliglotas)

Em projetos que combinam **Kotlin, Scala ou Groovy** com **Java**, o `bean-builder` garante a ordem correta de compilação:

1. Primeiro, executa o compilador da linguagem secundária (`kotlinc`, `scalac` ou `groovyc`) apontando para os fontes Java no classpath de análise.
2. Em seguida, executa o `javac` sobre os arquivos `.java`, incluindo os `.class` recém-gerados no classpath.

---

## Regras de Merge do Fat JAR (`bean build --release`)

Ao gerar o Uber-JAR (`target/<nome>-<versao>-all.jar`), o `bean-builder` mescla as classes do projeto com todas as dependências de produção aplicando duas regras essenciais:

1. **Descarte de assinaturas (`META-INF/*.SF`, `META-INF/*.DSA`, `META-INF/*.RSA`):** Assinaturas de JARs de terceiros são removidas automaticamente para evitar `SecurityException` ao executar o Fat JAR.
2. **Concatenação de `META-INF/services/*`:** Arquivos de ServiceLoader (como drivers JDBC ou provedores SLF4J/SPI) com o mesmo nome são concatenados em vez de sobrescritos.

---

## Referência de Comandos

| Comando | Descrição |
| :--- | :--- |
| `bean build` | Compila o projeto em modo desenvolvimento com cache incremental |
| `bean build --release` | Compila e empacota o Fat JAR em `target/<nome>-<versao>-all.jar` |
| `bean run [-- <args>]` | Compila (se necessário) e executa a `main-class` do projeto |
| `bean exec <jar> [--jdk <spec>] [-- <args>]` | Executa qualquer JAR ou Fat JAR de forma isolada usando a JDK escolhida |
| `bean test` | Compila `src/test` e executa a suíte de testes (JUnit 5) |
| `bean clean` | Remove o diretório `target/` e o estado incremental |

---

[← Anterior: Manifesto e Lockfile](./06-manifesto-e-lockfile.md) | [Voltar ao Índice](../README.md)
