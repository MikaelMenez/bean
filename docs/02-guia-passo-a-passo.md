[← Anterior: Instalação](./01-instalacao.md) | [Voltar ao Índice](../README.md) | [Próximo: Arquitetura Interna →](./03-arquitetura.md)

---

# 02. Guia Passo a Passo

Neste guia, vamos **simular** a criação, evolução, teste e empacotamento de um projeto real chamado `api-pedidos` usando apenas o `bean`.

---

## Passo 1 — Preparando o ambiente

Primeiro, liste as distribuições de JDK disponíveis e instale o Eclipse Temurin 21:

```bash
bean jdk list --available temurin
```

```text
Available JDKs for temurin (linux-x86_64-glibc):
  temurin@21.0.5+11   (LTS)
  temurin@17.0.13+11  (LTS)
  temurin@11.0.25+9   (LTS)
```

Instale a JDK e o compilador Kotlin:

```bash
bean jdk install temurin@21
bean tools install kotlin@2.0.20
```

```text
Downloading temurin@21.0.5+11 (194.2 MB)... [====================] 100%
Installed temurin@21.0.5+11 to ~/.bean/jdks/temurin@21.0.5+11
Set temurin@21.0.5+11 as current default JDK.

Downloading kotlin@2.0.20 (72.4 MB)... [====================] 100%
Installed kotlin@2.0.20 to ~/.bean/tools/kotlin@2.0.20
```

---

## Passo 2 — Criando o projeto

Crie o projeto `api-pedidos` configurado para Kotlin:

```bash
bean new api-pedidos --lang kotlin --group br.com.exemplo
cd api-pedidos
```

O `bean` gera a seguinte estrutura inicial:

```text
api-pedidos/
├── Bean.toml
├── .gitignore
└── src/
    ├── main/
    │   └── kotlin/
    │       └── br/com/exemplo/Main.kt
    └── test/
        └── kotlin/
            └── br/com/exemplo/MainTest.kt
```

Conteúdo inicial do `Bean.toml`:

```toml
[project]
name = "api-pedidos"
version = "0.1.0"
group = "br.com.exemplo"
main-class = "br.com.exemplo.MainKt"

[toolchain]
jdk = "temurin@21"
kotlin = "2.0.20"

[dependencies]

[dev-dependencies]
```

---

## Passo 3 — Adicionando dependências

Adicione uma biblioteca de logging (`slf4j-api`) para produção e o JUnit 5 para testes (`--dev`):

```bash
bean add org.slf4j:slf4j-api:2.0.16
bean add org.junit.jupiter:junit-jupiter:5.11.3 --dev
```

```text
Resolving dependencies from Maven Central...
  + org.slf4j:slf4j-api:2.0.16
  + org.junit.jupiter:junit-jupiter:5.11.3 (dev)
    + org.junit.jupiter:junit-jupiter-api:5.11.3
    + org.junit.jupiter:junit-jupiter-params:5.11.3
    + org.junit.jupiter:junit-jupiter-engine:5.11.3
Updated Bean.toml and Bean.lock (6 packages locked).
```

O `Bean.toml` é atualizado automaticamente:

```toml
[dependencies]
"org.slf4j:slf4j-api" = "2.0.16"

[dev-dependencies]
"org.junit.jupiter:junit-jupiter" = "5.11.3"
```

E o `Bean.lock` trava todas as versões transitivas e seus hashes SHA-256 para garantir builds idênticos em qualquer máquina.

---

## Passo 4 — Compilando e rodando em desenvolvimento

Execute o primeiro build:

```bash
bean build
```

```text
   Compiling api-pedidos v0.1.0 (kotlin 2.0.20, temurin 21.0.5)
    Finished dev target(s) in 1.84s
```

Se você rodar `bean build` novamente sem alterar nenhum arquivo, o cache incremental entra em ação:

```bash
bean build
```

```text
       Fresh api-pedidos v0.1.0 (cached)
    Finished dev target(s) in 0.03s
```

Para executar a aplicação passando argumentos após `--`:

```bash
bean run -- --port 8080
```

```text
     Running `br.com.exemplo.MainKt --port 8080`
[INFO] api-pedidos iniciado na porta 8080
```

---

## Passo 5 — Testando a aplicação

Rode a suíte de testes com `bean test`:

```bash
bean test
```

```text
   Compiling test sources...
     Running JUnit 5 (api-pedidos)...

├─ br.com.exemplo.MainTest
│  ✔ deve inicializar contexto da aplicacao (12ms)
│  ✔ deve validar pedido com valor positivo (4ms)

Test run finished after 48ms
[  2 tests found, 2 passed, 0 failed, 0 skipped ]
```

---

## Passo 6 — Empacotando e executando o artefato final

Gere o **Fat JAR (Uber-JAR)** pronto para produção com `--release`:

```bash
bean build --release
```

```text
   Compiling api-pedidos v0.1.0 (release)
   Packaging target/api-pedidos-0.1.0-all.jar (4.2 MB)
    Finished release target(s) in 2.11s
```

Por fim, execute o artefato de forma isolada em qualquer ambiente usando `bean exec`, especificando a JDK desejada:

```bash
bean exec target/api-pedidos-0.1.0-all.jar --jdk temurin@21 -- --port 9090
```

```text
[INFO] api-pedidos iniciado na porta 9090
```

---

[← Anterior: Instalação](./01-instalacao.md) | [Voltar ao Índice](../README.md) | [Próximo: Arquitetura Interna →](./03-arquitetura.md)
