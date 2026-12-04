use clap::{Args, Parser, Subcommand, ValueEnum};

/// Gerenciador de toolchains e ferramenta de build para o ecossistema JVM.
#[derive(Debug, Parser)]
#[command(name = "bean", version, about = "Gerenciador de toolchains JVM em Rust")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Cria um novo projeto JVM em um novo diretório
    New(NewArgs),

    /// Inicializa um projeto Bean no diretório atual
    Init(InitArgs),

    /// Adiciona uma ou mais dependências Maven ao Bean.toml e atualiza o Bean.lock
    Add(AddArgs),

    /// Remove uma ou mais dependências do Bean.toml e limpa transitivas órfãs do Bean.lock
    Remove(RemoveArgs),

    /// Sincroniza o cache local e o Bean.lock com o Bean.toml
    Sync(SyncArgs),

    /// Atualiza as dependências do projeto e regenera o Bean.lock
    Update,

    /// Gerencia distribuições e versões de JDKs isoladas em ~/.bean/jdks/
    Jdk(JdkArgs),

    /// Gerencia compiladores e CLIs standalone (Kotlin, Scala, Clojure, Groovy) em ~/.bean/tools/
    Tools(ToolsArgs),
}

#[derive(Debug, Args)]
pub struct AddArgs {
    /// Coordenadas Maven (ex: org.slf4j:slf4j-api:2.0.16 ou org.slf4j:slf4j-api)
    #[arg(required = true)]
    pub coords: Vec<String>,

    /// Adiciona na seção [dev-dependencies]
    #[arg(long)]
    pub dev: bool,
}

#[derive(Debug, Args)]
pub struct RemoveArgs {
    /// Coordenadas Maven a remover (ex: org.slf4j:slf4j-api)
    #[arg(required = true)]
    pub coords: Vec<String>,

    /// Remove da seção [dev-dependencies]
    #[arg(long)]
    pub dev: bool,
}

#[derive(Debug, Args)]
pub struct SyncArgs {
    /// Falha imediatamente se o Bean.lock estiver desatualizado em relação ao Bean.toml
    #[arg(long)]
    pub locked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ProjectLang {
    Java,
    Kotlin,
    Scala,
    Clojure,
    Groovy,
}

#[derive(Debug, Args)]
pub struct ScaffoldOptions {
    /// Linguagem principal do projeto
    #[arg(long, value_enum, default_value_t = ProjectLang::Java)]
    pub lang: ProjectLang,

    /// Pacote base (equivalente ao groupId do Maven)
    #[arg(long, default_value = "com.example")]
    pub group: String,

    /// Cria estrutura de biblioteca (sem main_class e com teste inicial)
    #[arg(long)]
    pub lib: bool,

    /// Especificação da JDK fixada em [toolchain] (padrão: ~/.bean/current ou temurin@21)
    #[arg(long)]
    pub jdk: Option<String>,

    /// Não inicializa repositório Git nem cria .gitignore
    #[arg(long)]
    pub no_git: bool,

    /// Sobrescreve arquivos/diretórios existentes
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct NewArgs {
    /// Nome do projeto e diretório a ser criado
    pub name: String,

    #[command(flatten)]
    pub options: ScaffoldOptions,
}

#[derive(Debug, Args)]
pub struct InitArgs {
    #[command(flatten)]
    pub options: ScaffoldOptions,
}

#[derive(Debug, Args)]
pub struct JdkArgs {
    #[command(subcommand)]
    pub command: JdkCommand,
}

#[derive(Debug, Subcommand)]
pub enum JdkCommand {
    /// Lista JDKs disponíveis na API Foojay ou instaladas localmente
    List {
        /// Filtra pela distribuição (ex: temurin, graalvm, zulu)
        distro: Option<String>,

        /// Lista apenas as JDKs já instaladas em ~/.bean/jdks/ sem acessar a rede
        #[arg(long)]
        installed: bool,

        /// Ignora o cache local e atualiza o catálogo a partir da API
        #[arg(long)]
        refresh: bool,
    },

    /// Instala uma JDK (ex: 21, graalvm@21, zulu@17.0.13)
    Install {
        /// Especificação da JDK (<versao> ou <distro>@<versao>)
        spec: String,

        /// Seleciona variantes com JavaFX embutido
        #[arg(long)]
        javafx: bool,
    },

    /// Define a JDK ativa para o projeto atual em Bean.toml
    Use {
        /// Especificação da JDK (<versao> ou <distro>@<versao>)
        spec: String,
    },

    /// Define a JDK padrão global (~/.bean/current)
    Default {
        /// Especificação da JDK (<versao> ou <distro>@<versao>)
        spec: String,
    },

    /// Remove uma JDK instalada de ~/.bean/jdks/
    Remove {
        /// Especificação da JDK (<versao> ou <distro>@<versao>)
        spec: String,
    },

    /// Imprime comandos de exportação de JAVA_HOME e PATH para o shell atual
    Env {
        /// Sobrescreve a detecção automática de shell
        #[arg(long, value_enum)]
        shell: Option<ShellKind>,
    },
}

#[derive(Debug, Args)]
pub struct ToolsArgs {
    #[command(subcommand)]
    pub command: ToolsCommand,
}

#[derive(Debug, Subcommand)]
pub enum ToolsCommand {
    /// Lista ferramentas e versões disponíveis ou instaladas localmente
    List {
        /// Filtra por ferramenta específica (kotlin, scala, clojure, groovy)
        tool: Option<String>,

        /// Lista apenas ferramentas e versões já instaladas em ~/.bean/tools/
        #[arg(long)]
        installed: bool,

        /// Ignora o cache local e consulta as APIs remotas novamente
        #[arg(long)]
        refresh: bool,
    },

    /// Instala uma ferramenta standalone (ex: kotlin, kotlin@2.0.20, scala@3.5.2)
    Install {
        /// Especificação da ferramenta (<tool> ou <tool>@<versao>)
        spec: String,
    },

    /// Fixa a versão da ferramenta no Bean.toml do projeto atual
    Use {
        /// Especificação da ferramenta (<tool>@<versao> ou <tool>)
        spec: String,
    },

    /// Atualiza o link global ~/.bean/tools/<tool>/current para a versão especificada
    Default {
        /// Especificação da ferramenta (<tool>@<versao>)
        spec: String,
    },

    /// Remove uma versão instalada de ~/.bean/tools/<tool>/<versao>/
    Remove {
        /// Especificação da ferramenta (<tool>@<versao> ou <tool>)
        spec: String,
    },

    /// Imprime comandos para exportar os diretórios bin/ das ferramentas ativas no PATH
    Env {
        /// Sobrescreve a detecção automática de shell
        #[arg(long, value_enum)]
        shell: Option<ShellKind>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ShellKind {
    Sh,
    Bash,
    Zsh,
    Fish,
    Powershell,
}
