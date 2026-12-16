use std::path::PathBuf;
use thiserror::Error;

/// Erros de domínio do gerenciador de toolchains e build `bean`.
#[derive(Debug, Error)]
pub enum BeanError {
    #[error("Não foi possível determinar o diretório home do usuário.")]
    HomeDirNotFound,

    #[error("Sistema operacional não suportado: {0}")]
    UnsupportedOs(String),

    #[error("Arquitetura de CPU não suportada: {0}")]
    UnsupportedArch(String),

    #[error("Especificação de JDK inválida: '{0}'. Use formatos como '21', 'temurin@21' ou 'zulu@17.0.13'.")]
    InvalidSpec(String),

    #[error("{0}")]
    InvalidInput(String),

    #[error("Ferramenta desconhecida: '{0}'. Ferramentas suportadas: kotlin, scala, clojure, groovy.")]
    UnsupportedTool(String),

    #[error("Especificação de ferramenta inválida: '{0}'. Use formatos como 'kotlin' ou 'kotlin@2.0.20'.")]
    InvalidToolSpec(String),

    #[error("Nome de projeto inválido ('{name}'): {reason}")]
    InvalidProjectName { name: String, reason: String },

    #[error("Group ID inválido ('{group}'): {reason}")]
    InvalidGroupId { group: String, reason: String },

    #[error("O diretório '{0}' já existe. Use --force para sobrescrever.")]
    DirectoryAlreadyExists(PathBuf),

    #[error("Já existe um arquivo Bean.toml em '{0}'. Use --force para sobrescrever.")]
    ManifestAlreadyExists(PathBuf),

    #[error("Nenhum arquivo Bean.toml encontrado a partir de '{0}' ou em seus diretórios pais.")]
    ManifestNotFound(PathBuf),

    #[error("Erro no manifesto {path}: {message}")]
    ManifestValidation { path: PathBuf, message: String },

    #[error("Coordenada Maven inválida: '{0}'. Use 'grupo:artefato' ou 'grupo:artefato:versao'.")]
    InvalidMavenCoord(String),

    #[error("Artefato Maven '{coord}' não encontrado nos repositórios configurados.")]
    MavenArtifactNotFound { coord: String },

    #[error("Falha ao interpretar XML Maven ({context}): {message}")]
    XmlParse { context: String, message: String },

    #[error("O arquivo Bean.lock está desatualizado em relação ao Bean.toml (--locked ativo). Execute `bean sync` para atualizá-lo.")]
    LockfileOutOfDate,

    #[error("Erro ao editar Bean.toml em {path}: {message}")]
    TomlEdit { path: PathBuf, message: String },

    #[error("Falha na verificação de integridade ({algo}) para '{filename}': esperado {expected}, obtido {actual}.")]
    ArtifactChecksumMismatch {
        algo: String,
        filename: String,
        expected: String,
        actual: String,
    },

    #[error("Nenhuma JDK encontrada para '{spec}' na plataforma {platform}.")]
    PackageNotFound { spec: String, platform: String },

    #[error("Versão '{spec}' não encontrada para a ferramenta '{tool}' na plataforma {platform}.")]
    ToolReleaseNotFound {
        tool: String,
        spec: String,
        platform: String,
    },

    #[error("A JDK '{0}' não está instalada localmente. Execute `bean jdk install {0}` para instalá-la.")]
    JdkNotInstalled(String),

    #[error("A ferramenta '{0}' não está instalada localmente. Execute `bean tools install {0}` para instalá-la.")]
    ToolNotInstalled(String),

    #[error("Múltiplas JDKs instaladas correspondem a '{spec}': {candidates}. Seja mais específico.")]
    AmbiguousInstalledJdk { spec: String, candidates: String },

    #[error("Múltiplas versões instaladas de '{tool}' correspondem a '{spec}': {candidates}. Seja mais específico.")]
    AmbiguousInstalledTool {
        tool: String,
        spec: String,
        candidates: String,
    },

    #[error("Nenhuma JDK ativa configurada (nem em Bean.toml nem em ~/.bean/current). Use `bean jdk install <spec>` ou `bean jdk default <spec>`.")]
    NoActiveJdk,

    #[error("Nenhuma ferramenta ativa encontrada em Bean.toml ou ~/.bean/tools/*/current. Use `bean tools install <tool>` primeiro.")]
    NoActiveTool,

    #[error("A JDK configurada em {manifest} ('{spec}') não está instalada. Execute `bean jdk install {spec}`.")]
    ProjectJdkNotInstalled { manifest: PathBuf, spec: String },

    #[error("A ferramenta '{tool}' configurada em {manifest} (versão '{version}') não está instalada. Execute `bean tools install {tool}@{version}`.")]
    ProjectToolNotInstalled {
        manifest: PathBuf,
        tool: String,
        version: String,
    },

    #[error("Binário executável '{binary}' não encontrado para '{tool}' em {path}.")]
    ToolBinaryNotFound {
        tool: String,
        binary: String,
        path: PathBuf,
    },

    #[error("Falha de rede ao consultar API remota: {0}")]
    Network(#[from] reqwest::Error),

    #[error("Limite de requisições (rate limit) atingido na API ({status}). {hint}")]
    RateLimited { status: u16, hint: String },

    #[error("A API retornou erro HTTP {status} ao acessar {url}: {body}")]
    HttpStatus {
        status: u16,
        url: String,
        body: String,
    },

    #[error("Falha na verificação de integridade SHA-256 para '{filename}': esperado {expected}, obtido {actual}. O arquivo corrompido foi removido.")]
    ChecksumMismatch {
        filename: String,
        expected: String,
        actual: String,
    },

    #[error("Formato de arquivo compactado não suportado: '{0}'")]
    UnsupportedArchive(String),

    #[error("Arquivo compactado inválido ou inseguro ({0})")]
    InvalidArchive(String),

    #[error("Erro ao ler/interpretar TOML em {path}: {source}")]
    TomlRead {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },

    #[error("Erro ao serializar configuração TOML: {0}")]
    TomlWrite(#[from] toml::ser::Error),

    #[error("Erro de JSON ({context}): {source}")]
    Json {
        context: String,
        #[source]
        source: serde_json::Error,
    },

    #[error("Erro ao montar variável PATH do ambiente: {0}")]
    JoinPaths(#[from] std::env::JoinPathsError),

    #[error("Arquivo JAR não encontrado: '{0}'")]
    JarNotFound(PathBuf),

    #[error("Nenhuma classe principal configurada. Defina `project.main_class` no Bean.toml ou passe `--main <CLASSE>`.")]
    MissingMainClass,

    #[error("Script '{0}' não encontrado na seção [scripts] do Bean.toml.")]
    ScriptNotFound(String),

    #[error("Falha na compilação ({compiler}): código de saída {code}.")]
    CompilationFailed { compiler: String, code: i32 },

    #[error("Nenhum framework de testes suportado encontrado (adicione `org.junit.jupiter:junit-jupiter` em [dev-dependencies] ou utilize `clojure.test`).")]
    NoTestFrameworkDetected,

    #[error("Erro de empacotamento ZIP/JAR ({context}): {message}")]
    ZipPackage { context: String, message: String },

    #[error("Não há suporte de distribuição pré-compilada para a plataforma {0}.")]
    UnsupportedReleaseTarget(String),

    #[error("Release '{tag}' não encontrada ou sem ativo '{asset}'.")]
    ReleaseAssetNotFound { tag: String, asset: String },

    #[error("Processo filho encerrado com código {code}.")]
    SubprocessExit { code: i32 },

    #[error("Erro de E/S: {0}")]
    Io(#[from] std::io::Error),
}
