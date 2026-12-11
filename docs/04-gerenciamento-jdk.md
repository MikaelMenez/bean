[← Anterior: Arquitetura Interna](./03-arquitetura.md) | [Voltar ao Índice](../README.md) | [Próximo: Ferramentas JVM →](./05-ferramentas-jvm.md)

---

# 04. Gerenciamento de JDK

O subcomando `bean jdk` substitui o SDKMAN! para descoberta, download, troca e remoção de JDKs, utilizando a **Foojay Disco API** como fonte oficial de metadados e binários verificados.

---

## Subcomandos Disponíveis

| Comando | Descrição |
| :--- | :--- |
| `bean jdk list` | Lista as JDKs instaladas localmente em `~/.bean/jdks/` |
| `bean jdk list --available [distro]` | Consulta a Foojay Disco API e lista versões disponíveis para download |
| `bean jdk install <spec>` | Baixa, verifica o checksum e instala a JDK especificada |
| `bean jdk use <spec>` | Define a JDK para a sessão atual do shell ou projeto |
| `bean jdk default <spec>` | Atualiza o link `~/.bean/current` para a JDK padrão global |
| `bean jdk remove <spec>` | Remove uma JDK instalada de `~/.bean/jdks/` |
| `bean jdk env` | Imprime os comandos `export JAVA_HOME=...` e `PATH` para o shell |

---

## Formatos de Especificação (`<spec>`)

Você pode informar a JDK de forma curta ou completa:

- **Apenas versão major (`21`):** Instala a distribuição padrão (`temurin`) na versão mais recente da linha 21.
- **Distribuição + versão major (`temurin@21`):** Instala a versão mais recente da linha 21 da distribuição Eclipse Temurin.
- **Versão exata (`graalvm@21.0.2`):** Instala exatamente a versão especificada.

Distribuições suportadas incluem `temurin`, `graalvm`, `corretto`, `zulu`, `liberica` e `openjdk`.

---

## Suporte a JavaFX (`--javafx`)

Para projetos desktop que exigem módulos JavaFX embutidos na JDK, utilize a flag `--javafx`:

```bash
bean jdk install zulu@21 --javafx
```

O `bean` consulta automaticamente os pacotes com bundle JavaFX na Foojay Disco API (como Azul Zulu FX ou BellSoft Liberica Full).

---

## Ordem de Precedência da JDK

Quando você executa `bean build`, `bean run` ou `bean test`, o `bean` resolve qual JDK usar seguindo estritamente esta ordem (da maior para a menor prioridade):

1. **Flag CLI `--jdk <spec>`:** Sobrescreve qualquer configuração (ex: `bean run --jdk graalvm@21`).
2. **Manifesto `Bean.toml`:** Campo `jdk` na seção `[toolchain]` do projeto atual.
3. **Padrão global `~/.bean/current`:** Definido via `bean jdk default <spec>`.

> [!TIP]
> Se o `Bean.toml` exigir uma JDK que ainda não está instalada localmente, o `bean` oferece ou realiza o download automático antes de iniciar o build.

---

[← Anterior: Arquitetura Interna](./03-arquitetura.md) | [Voltar ao Índice](../README.md) | [Próximo: Ferramentas JVM →](./05-ferramentas-jvm.md)
