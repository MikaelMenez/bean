[← Anterior: Ferramentas JVM](./05-ferramentas-jvm.md) | [Voltar ao Índice](../README.md) | [Próximo: Build e Execução →](./07-build-e-execucao.md)

---

# 06. Manifesto (`Bean.toml`) e Lockfile (`Bean.lock`)

O `Bean.toml` é a única fonte de verdade declarativa do seu projeto, enquanto o `Bean.lock` garante que o grafo de dependências seja reproduzido de forma idêntica em qualquer máquina ou pipeline de CI/CD.

---

## Referência Completa do `Bean.toml`

```toml
[project]
name = "api-pedidos"              # Nome do artefato
version = "0.1.0"                 # Versão SemVer
group = "br.com.exemplo"          # GroupId Maven
main-class = "br.com.exemplo.MainKt" # Classe principal para `bean run` e Fat JAR

[toolchain]
jdk = "temurin@21"                # JDK exigida pelo projeto
kotlin = "2.0.20"                 # Compilador standalone opcional (kotlin, scala, clojure, groovy)

[dependencies]
"org.slf4j:slf4j-api" = "2.0.16"
# Exemplo de BOM (Bill of Materials)
"org.springframework.boot:spring-boot-dependencies" = { version = "3.3.5", bom = true }

[dev-dependencies]
"org.junit.jupiter:junit-jupiter" = "5.11.3"

[repositories]
# O Maven Central já é incluído por padrão; adicione repositórios extras aqui:
jitpack = "https://jitpack.io"

[build]
source-dir = "src/main"           # Diretório padrão de código-fonte
test-dir = "src/test"             # Diretório padrão de testes
javac-args = ["-Xlint:unchecked"] # Flags extras passadas ao javac

[scripts]
# Atalhos customizados executáveis via `bean run-script <nome>`
check = "bean test && bean build --release"
```

---

## Como funciona o `Bean.lock`

Sempre que você adiciona, remove ou atualiza dependências, o `bean-deps` gera ou atualiza o arquivo `Bean.lock` na raiz do projeto.

### Resolução de Conflitos (*Nearest-Wins*)

Seguindo o modelo do Maven, quando duas dependências transitivas solicitam versões diferentes da mesma biblioteca, o `bean` aplica a estratégia **Nearest-Wins**: vence a versão que estiver mais próxima da raiz do grafo de dependências (menor profundidade).

### Suporte a BOMs (*Bill of Materials*)

Quando uma dependência é marcada com `bom = true`, o `bean-deps` importa a seção `<dependencyManagement>` do `.pom` correspondente e aplica essas versões automaticamente às dependências gerenciadas, evitando que você precise declarar versões manualmente.

### Uso em CI/CD com `--locked`

Em pipelines de integração contínua, utilize a flag `--locked`:

```bash
bean build --locked
```

Com `--locked`, o `bean` falha imediatamente se o `Bean.toml` tiver sido alterado sem atualizar o `Bean.lock`, garantindo builds 100% determinísticos.

> [!IMPORTANT]
> Faça commit do `Bean.lock` no controle de versão (Git) junto com o `Bean.toml`, inclusive para aplicações finais.

---

[← Anterior: Ferramentas JVM](./05-ferramentas-jvm.md) | [Voltar ao Índice](../README.md) | [Próximo: Build e Execução →](./07-build-e-execucao.md)
