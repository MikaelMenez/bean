#!/bin/sh
# Instalador oficial do bean para Linux e macOS (POSIX sh).
# Uso:
#   curl -fsSL https://raw.githubusercontent.com/mikaelmenezes/bean/master/install.sh | sh
#   BEAN_VERSION=v0.1.0 curl -fsSL https://raw.githubusercontent.com/mikaelmenezes/bean/master/install.sh | sh

set -eu

BEAN_REPO="${BEAN_REPO:-MikaelMenez/bean}"
BEAN_HOME="${BEAN_HOME:-$HOME/.bean}"
INSTALL_DIR="${BEAN_INSTALL_DIR:-$BEAN_HOME/bin}"
VERSION="${BEAN_VERSION:-}"

log() {
    printf '%s\n' "$*"
}

err() {
    printf 'Erro: %s\n' "$*" >&2
    exit 1
}

need_cmd() {
    if ! command -v "$1" >/dev/null 2>&1; then
        err "comando obrigatório não encontrado: '$1'"
    fi
}

parse_args() {
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --version)
                [ "$#" -ge 2 ] || err "--version requer um argumento (ex: --version v0.1.0)"
                VERSION="$2"
                shift 2
                ;;
            --version=*)
                VERSION="${1#*=}"
                shift
                ;;
            -h|--help)
                cat <<'EOF'
Instalador do bean (Linux/macOS)

Opções:
  --version <TAG>   Instala uma tag específica (ex: v0.1.0). Padrão: latest.
  -h, --help        Exibe esta ajuda.

Variáveis de ambiente:
  BEAN_VERSION      Tag da versão desejada (ex: v0.1.0)
  BEAN_INSTALL_DIR  Diretório de instalação do binário (padrão: ~/.bean/bin)
  BEAN_HOME         Diretório base do bean (padrão: ~/.bean)
  BEAN_REPO         Repositório GitHub (padrão: MikaelMenez/bean)
EOF
                exit 0
                ;;
            *)
                err "argumento desconhecido: '$1'"
                ;;
        esac
    done
}

detect_target() {
    os_name="$(uname -s)"
    arch_name="$(uname -m)"

    case "$os_name" in
        Linux)
            os_target="unknown-linux-musl"
            ;;
        Darwin)
            os_target="apple-darwin"
            ;;
        *)
            err "sistema operacional não suportado por este script: '$os_name' (use install.ps1 no Windows)"
            ;;
    esac

    case "$arch_name" in
        x86_64|amd64|x64)
            arch_target="x86_64"
            ;;
        aarch64|arm64)
            arch_target="aarch64"
            ;;
        *)
            err "arquitetura de CPU não suportada: '$arch_name'"
            ;;
    esac

    printf '%s-%s\n' "$arch_target" "$os_target"
}

fetch_to_file() {
    url="$1"
    dest="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --proto '=https' --tlsv1.2 -H "User-Agent: bean-installer" "$url" -o "$dest"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$dest" "$url"
    else
        err "é necessário ter 'curl' ou 'wget' instalado para baixar o bean"
    fi
}

fetch_text() {
    url="$1"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --proto '=https' --tlsv1.2 -H "User-Agent: bean-installer" -H "Accept: application/vnd.github+json" "$url"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO- "$url"
    else
        err "é necessário ter 'curl' ou 'wget' instalado para consultar a API do GitHub"
    fi
}

resolve_version() {
    if [ -n "$VERSION" ] && [ "$VERSION" != "latest" ]; then
        case "$VERSION" in
            v*) printf '%s\n' "$VERSION" ;;
            *)  printf 'v%s\n' "$VERSION" ;;
        esac
        return
    fi

    api_url="https://api.github.com/repos/$BEAN_REPO/releases/latest"
    json="$(fetch_text "$api_url")" || err "falha ao consultar a última release em $api_url"
    tag="$(printf '%s\n' "$json" | tr '\n' ' ' | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')"
    [ -n "$tag" ] || err "não foi possível extrair 'tag_name' da resposta da API do GitHub"
    printf '%s\n' "$tag"
}

verify_sha256() {
    archive_path="$1"
    sha_file_path="$2"

    expected="$(awk 'NF { print $1; exit }' "$sha_file_path" | tr 'A-F' 'a-f')"
    [ -n "$expected" ] || err "arquivo .sha256 vazio ou inválido: $sha_file_path"

    if command -v sha256sum >/dev/null 2>&1; then
        actual="$(sha256sum "$archive_path" | awk '{ print $1 }' | tr 'A-F' 'a-f')"
    elif command -v shasum >/dev/null 2>&1; then
        actual="$(shasum -a 256 "$archive_path" | awk '{ print $1 }' | tr 'A-F' 'a-f')"
    else
        err "nem 'sha256sum' nem 'shasum' foram encontrados para validar o checksum"
    fi

    if [ "$expected" != "$actual" ]; then
        err "falha na verificação SHA-256! Esperado: $expected | Obtido: $actual"
    fi
}

path_contains() {
    dir_to_check="$1"
    case ":${PATH:-}:" in
        *":$dir_to_check:"*) return 0 ;;
        *) return 1 ;;
    esac
}

detect_profile_file() {
    shell_name="$(basename "${SHELL:-sh}")"
    case "$shell_name" in
        fish)
            printf '%s\n' "$HOME/.config/fish/config.fish"
            ;;
        zsh)
            printf '%s\n' "${ZDOTDIR:-$HOME}/.zshrc"
            ;;
        bash)
            if [ "$(uname -s)" = "Darwin" ] && [ ! -f "$HOME/.bashrc" ] && [ -f "$HOME/.bash_profile" ]; then
                printf '%s\n' "$HOME/.bash_profile"
            else
                printf '%s\n' "$HOME/.bashrc"
            fi
            ;;
        *)
            printf '%s\n' "$HOME/.profile"
            ;;
    esac
}

build_bean_path_colon() {
    printf '%s' "$INSTALL_DIR:$BEAN_HOME/current/bin:$BEAN_HOME/tools/kotlin/current/bin:$BEAN_HOME/tools/scala/current/bin:$BEAN_HOME/tools/clojure/current/bin:$BEAN_HOME/tools/groovy/current/bin"
}

configure_shell_path() {
    jdk_bin="$BEAN_HOME/current/bin"
    kotlin_bin="$BEAN_HOME/tools/kotlin/current/bin"
    scala_bin="$BEAN_HOME/tools/scala/current/bin"
    clojure_bin="$BEAN_HOME/tools/clojure/current/bin"
    groovy_bin="$BEAN_HOME/tools/groovy/current/bin"

    if path_contains "$INSTALL_DIR" \
        && path_contains "$jdk_bin" \
        && path_contains "$kotlin_bin" \
        && path_contains "$scala_bin" \
        && path_contains "$clojure_bin" \
        && path_contains "$groovy_bin"; then
        return 0
    fi

    profile_file="$(detect_profile_file)"
    profile_dir="$(dirname "$profile_file")"
    mkdir -p "$profile_dir"

    shell_name="$(basename "${SHELL:-sh}")"
    marker="# >>> bean toolchain PATH >>>"

    if [ -f "$profile_file" ] && grep -Fq "$marker" "$profile_file"; then
        return 0
    fi

    if [ "$shell_name" = "fish" ]; then
        cat >>"$profile_file" <<EOF

$marker
set -gx PATH "$INSTALL_DIR" "$jdk_bin" "$kotlin_bin" "$scala_bin" "$clojure_bin" "$groovy_bin" \$PATH
# <<< bean toolchain PATH <<<
EOF
    else
        bean_paths="$(build_bean_path_colon)"
        cat >>"$profile_file" <<EOF

$marker
export PATH="$bean_paths:\$PATH"
# <<< bean toolchain PATH <<<
EOF
    fi

    log "PATH atualizado em $profile_file"
    UPDATED_PROFILE="$profile_file"
    UPDATED_SHELL="$shell_name"
}

main() {
    parse_args "$@"
    need_cmd uname
    need_cmd tar
    need_cmd mktemp
    need_cmd awk
    need_cmd find

    target="$(detect_target)"
    tag="$(resolve_version)"
    archive_name="bean-${target}.tar.gz"
    base_url="https://github.com/$BEAN_REPO/releases/download/$tag"

    TMP_DIR="$(mktemp -d)"
    trap 'rm -rf "$TMP_DIR"' EXIT INT TERM

    archive_path="$TMP_DIR/$archive_name"
    sha_path="$TMP_DIR/${archive_name}.sha256"
    extract_dir="$TMP_DIR/extract"
    mkdir -p "$extract_dir"

    log "Baixando bean $tag ($target)..."
    fetch_to_file "$base_url/$archive_name" "$archive_path"
    fetch_to_file "$base_url/${archive_name}.sha256" "$sha_path"

    log "Verificando integridade SHA-256..."
    verify_sha256 "$archive_path" "$sha_path"

    tar -xzf "$archive_path" -C "$extract_dir"
    extracted_bin="$(find "$extract_dir" -maxdepth 2 -type f -name 'bean' | head -n 1)"
    [ -n "$extracted_bin" ] && [ -f "$extracted_bin" ] || err "binário 'bean' não encontrado dentro do pacote $archive_name"

    mkdir -p "$INSTALL_DIR" "$BEAN_HOME/jdks" "$BEAN_HOME/tools" "$BEAN_HOME/cache"
    tmp_bin="$INSTALL_DIR/.bean.tmp.$$"
    cp "$extracted_bin" "$tmp_bin"
    chmod 0755 "$tmp_bin"
    mv "$tmp_bin" "$INSTALL_DIR/bean"

    UPDATED_PROFILE=""
    UPDATED_SHELL=""
    configure_shell_path

    log ""
    log "bean $tag instalado com sucesso em $INSTALL_DIR/bean"
    if [ -n "$UPDATED_PROFILE" ]; then
        if [ "$UPDATED_SHELL" = "fish" ]; then
            log "Reinicie o terminal ou execute: source \"$UPDATED_PROFILE\""
        else
            log "Reinicie o terminal ou execute: . \"$UPDATED_PROFILE\""
        fi
    elif ! path_contains "$INSTALL_DIR"; then
        bean_paths="$(build_bean_path_colon)"
        log "Adicione ao seu PATH: export PATH=\"$bean_paths:\$PATH\""
    fi
}

main "$@"
