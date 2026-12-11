[← Voltar ao Índice](../README.md) | [Próximo: Guia Passo a Passo →](./02-guia-passo-a-passo.md)

---

# 01. Instalação e Configuração

O `bean` é distribuído como um **binário único estático** sem dependências externas (não requer Rust, Java ou Python pré-instalados).

---

## Instalação Automática (Recomendada)

### Linux e macOS

```bash
curl -fsSL https://raw.githubusercontent.com/mikaelmenezes/bean/master/install.sh | sh
```

O script detecta automaticamente a arquitetura (`x86_64` ou `aarch64`), baixa o binário correspondente para `~/.bean/bin/bean` e adiciona o diretório ao seu perfil de shell (`~/.bashrc`, `~/.zshrc` ou `~/.profile`).

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/mikaelmenezes/bean/master/install.ps1 | iex
```

O script instala o executável em `%USERPROFILE%\.bean\bin\bean.exe` e atualiza a variável de ambiente `PATH` do usuário automaticamente.

> [!NOTE]
> No Windows, não é necessário executar o PowerShell como Administrador. O `bean` utiliza **NTFS Junctions** para gerenciar links de JDKs e ferramentas sem exigir privilégios elevados.

---

## Instalação Manual (GitHub Releases)

Caso prefira baixar os artefatos manualmente ou esteja configurando uma imagem Docker / pipeline de CI:

1. Acesse a página de [GitHub Releases](https://github.com/mikaelmenezes/bean/releases) e baixe o arquivo correspondente à sua plataforma:
   - **Linux (`x86_64`):** `bean-x86_64-unknown-linux-musl.tar.gz`
   - **Linux (`aarch64`):** `bean-aarch64-unknown-linux-musl.tar.gz`
   - **macOS (`Apple Silicon`):** `bean-aarch64-apple-darwin.tar.gz`
   - **macOS (`Intel`):** `bean-x86_64-apple-darwin.tar.gz`
   - **Windows (`x86_64`):** `bean-x86_64-pc-windows-msvc.zip`

2. Verifique a integridade do download com o hash **SHA-256** publicado no arquivo `checksums.txt` da release:

```bash
# Linux / macOS
sha256sum -c checksums.txt --ignore-missing
```

```powershell
# Windows (PowerShell)
Get-FileHash .\bean-x86_64-pc-windows-msvc.zip -Algorithm SHA256
```

3. Extraia o binário e mova-o para um diretório incluído no seu `PATH` (por exemplo, `~/.bean/bin/` ou `/usr/local/bin/`).

> [!TIP]
> O binário Linux é compilado estaticamente com **`musl`**, garantindo que ele rode em qualquer distribuição (Alpine, Ubuntu, Debian, Fedora, Arch) independentemente da versão da `glibc` instalada.

---

## Configurando o Ambiente no Shell

Para que ferramentas externas (como sua IDE ou scripts existentes) enxerguem o `JAVA_HOME` e os compiladores gerenciados pelo `bean`, você pode exportar as variáveis de ambiente diretamente no shell:

### Linux e macOS (`bash` / `zsh`)

```bash
eval "$(bean jdk env)"
eval "$(bean tools env)"
```

### Windows (PowerShell)

```powershell
bean jdk env --shell powershell | Invoke-Expression
bean tools env --shell powershell | Invoke-Expression
```

Verifique se a instalação está funcionando:

```bash
bean --version
```

Saída esperada:

```text
bean 0.4.0 (x86_64-unknown-linux-musl)
```

---

## Atualizando o `bean`

Para atualizar o próprio CLI para a versão mais recente publicada no GitHub Releases, execute:

```bash
bean self-update
```

Saída esperada:

```text
Checking for updates...
Downloading bean v0.4.1...
Verifying SHA-256 checksum... OK
Updated bean from 0.4.0 to 0.4.1!
```

---

[← Voltar ao Índice](../README.md) | [Próximo: Guia Passo a Passo →](./02-guia-passo-a-passo.md)
