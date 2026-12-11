# 08. Migração de Projetos Maven e Gradle (`bean import`)

O subcomando `bean import` permite migrar projetos JVM existentes baseados em **Maven** ou **Gradle** (Groovy DSL e Kotlin DSL) para um projeto nativo gerenciado por `Bean.toml` e `Bean.lock`.

---

## Uso Básico

```bash
bean import [PATH] [--dry-run] [--force] [--no-sync] [--keep-legacy]
```

### Opções

| Flag | Descrição |
| :--- | :--- |
| `PATH` | Diretório raiz do projeto a ser importado (padrão: `.`). |
| `--dry-run` | Analisa o projeto, exibe no terminal o `Bean.toml` que seria gerado e o resumo da importação, sem gravar arquivos em disco. |
| `--force` | Sobrescreve um `Bean.toml` já existente no diretório (por padrão, o comando aborta com erro caso `Bean.toml` já exista). |
| `--no-sync` | Gera apenas o `Bean.toml`, sem disparar a resolução de dependências e criação do `Bean.lock`. |
| `--keep-legacy` | Comportamento padrão (`true`): mantém os arquivos originais (`pom.xml`, `build.gradle*`) intactos para segurança. |

---

## Detecção Automática do Sistema de Build

O `bean import` inspeciona o diretório `PATH` nesta ordem de prioridade:

1. **Gradle Kotlin DSL**: `build.gradle.kts` (com `settings.gradle.kts` e `gradle/libs.versions.toml` opcionais)
2. **Gradle Groovy DSL**: `build.gradle` (com `settings.gradle` e `gradle/libs.versions.toml` opcionais)
3. **Maven**: `pom.xml`

Se `pom.xml` e `build.gradle(.kts)` coexistirem na mesma raiz, o `bean` emite um aviso claro informando qual arquivo foi priorizado. Caso nenhum sistema de build seja encontrado, o comando orienta o uso de `bean init`.

---

## O que é Extraído

### Projetos Maven (`pom.xml`)

- **Identidade (`[project]`)**: `name` (`<artifactId>`), `group` (`<groupId>` ou herdado de `<parent>`), `version` (ou herdado de `<parent>`, fallback `"0.1.0"`) e `main_class` (`exec.mainClass` ou plugins `maven-shade-plugin`, `maven-jar-plugin`, `exec-maven-plugin`, `spring-boot-maven-plugin`).
- **Toolchain (`[toolchain]`)**:
  - JDK via `<maven.compiler.release>`, `<maven.compiler.source>`, `<maven.compiler.target>` ou `<java.version>` (normalizando `1.8` para `temurin@8`).
  - Kotlin via `kotlin-maven-plugin` ou `org.jetbrains.kotlin:kotlin-stdlib*`.
  - Scala via `scala-maven-plugin` ou `org.scala-lang:scala-library` / `scala3-library_3`.
- **Repositórios (`[repositories]`)**: repositórios extras (ex.: JitPack, Google Maven), omitindo o Maven Central padrão.
- **Dependências (`[dependencies]` e `[dev-dependencies]`)**:
  - Interpolação de propriedades `${...}` (incluindo `${project.version}` e `${project.groupId}`).
  - Resolução de versões gerenciadas em `<dependencyManagement>`.
  - Mapeamento de `<scope>`: `compile`/`runtime` -> `[dependencies]`, `test` -> `[dev-dependencies]`, e `provided`/`system` listados como comentário para revisão.
  - Preservação de `<classifier>` (`group:artifact:classifier = "version"`).

### Projetos Gradle (`build.gradle` / `build.gradle.kts`)

- **Identidade (`[project]`)**: `name` via `rootProject.name` em `settings.gradle(.kts)` (fallback: nome do diretório), `group`, `version` e `main_class` (`mainClass.set(...)`, `mainClass = ...`, `mainClassName = ...`).
- **Toolchain (`[toolchain]`)**: `jvmToolchain(...)`, `JavaLanguageVersion.of(...)`, `sourceCompatibility`, plugin `kotlin("jvm")` / `org.jetbrains.kotlin.jvm`, além de `scala` e `groovy`.
- **Gradle Version Catalog (`gradle/libs.versions.toml`)**: resolve referências `libs.*` para coordenadas Maven reais (`group:artifact` e versão).
- **Dependências e Variáveis**: suporta sintaxe Kotlin DSL e Groovy DSL (inclusive notação de mapa `group: ..., name: ..., version: ...`), variáveis `val`/`var`/`def` e interpolações `$var` / `${var}`.
- **Repositórios**: mapeia `google()`, `maven { url = uri("...") }` / `maven { url '...' }`, omitindo `mavenCentral()`.

---

## Avisos e Itens para Revisão

Ao final da execução, o `bean import` exibe um resumo com:
- Sistema de build detectado e toolchain configurada;
- Quantidade de dependências importadas (`compile/runtime` e `test`);
- Avisos sobre projetos multi-módulo (`<modules>` ou múltiplos `include(...)`), diretórios de código customizados (`<sourceDirectory>` / `sourceSets`) ou dependências não migradas automaticamente.
