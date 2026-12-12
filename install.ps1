<#
.SYNOPSIS
    Instalador oficial do bean para Windows (PowerShell 5.1 e PowerShell 7+).
.EXAMPLE
    irm https://raw.githubusercontent.com/mikaelmenez/bean/master/install.ps1 | iex
.EXAMPLE
    $env:BEAN_VERSION = "v0.1.0"; irm https://raw.githubusercontent.com/mikaelmenez/bean/master/install.ps1 | iex
#>

function Install-Bean {
    [CmdletBinding()]
    param(
        [string]$Version = $env:BEAN_VERSION
    )

    $ErrorActionPreference = 'Stop'

    # Garante TLS 1.2+ no PowerShell 5.1 (.NET Framework).
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    } catch {
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    }

    $Repo = if ($env:BEAN_REPO) { $env:BEAN_REPO } else { "mikaelmenez/bean" }
    $BeanHome = if ($env:BEAN_HOME) { $env:BEAN_HOME } else { Join-Path $env:USERPROFILE ".bean" }
    $InstallDir = if ($env:BEAN_INSTALL_DIR) { $env:BEAN_INSTALL_DIR } else { Join-Path $BeanHome "bin" }

    function Get-WindowsTarget {
        $arch = $null
        try {
            $arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
        } catch {
            $arch = $env:PROCESSOR_ARCHITECTURE
        }

        switch ($arch.ToUpperInvariant()) {
            "X64"   { return "x86_64-pc-windows-msvc" }
            "AMD64" { return "x86_64-pc-windows-msvc" }
            "ARM64" { return "aarch64-pc-windows-msvc" }
            default { throw "Arquitetura Windows não suportada: '$arch'." }
        }
    }

    function Resolve-ReleaseTag {
        param([string]$Requested)

        if (-not [string]::IsNullOrWhiteSpace($Requested) -and $Requested -ne "latest") {
            if ($Requested.StartsWith("v")) { return $Requested }
            return "v$Requested"
        }

        $apiUrl = "https://api.github.com/repos/$Repo/releases/latest"
        $headers = @{
            "User-Agent" = "bean-installer"
            "Accept"     = "application/vnd.github+json"
        }
        $release = Invoke-RestMethod -Uri $apiUrl -Headers $headers
        if (-not $release.tag_name) {
            throw "Não foi possível obter 'tag_name' da API do GitHub em $apiUrl."
        }
        return [string]$release.tag_name
    }

    function Add-ToUserPath {
        param([string[]]$Directories)

        $currentUserPath = [Environment]::GetEnvironmentVariable("Path", "User")
        $entries = @()
        if (-not [string]::IsNullOrWhiteSpace($currentUserPath)) {
            $entries = $currentUserPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
        }

        $normalizedExisting = @{}
        foreach ($entry in $entries) {
            $normalizedExisting[$entry.Trim().TrimEnd('\').ToLowerInvariant()] = $true
        }

        $updated = New-Object System.Collections.Generic.List[string]
        $addedAny = $false
        foreach ($dir in $Directories) {
            $norm = $dir.Trim().TrimEnd('\').ToLowerInvariant()
            if (-not $normalizedExisting.ContainsKey($norm)) {
                $updated.Add($dir)
                $normalizedExisting[$norm] = $true
                $addedAny = $true
            }
        }
        foreach ($entry in $entries) {
            $updated.Add($entry)
        }

        if ($addedAny) {
            $newPath = ($updated -join ';')
            [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
            Write-Host "PATH de usuário atualizado com: $($Directories -join ';')"
        }

        # Atualiza o PATH na sessão atual do PowerShell.
        $sessionEntries = ($env:Path -split ';') | ForEach-Object { $_.Trim().TrimEnd('\').ToLowerInvariant() }
        foreach ($dir in $Directories) {
            $norm = $dir.Trim().TrimEnd('\').ToLowerInvariant()
            if ($sessionEntries -notcontains $norm) {
                $env:Path = "$dir;$env:Path"
            }
        }
    }

    $Target = Get-WindowsTarget
    $Tag = Resolve-ReleaseTag -Requested $Version
    $ArchiveName = "bean-$Target.zip"
    $BaseUrl = "https://github.com/$Repo/releases/download/$Tag"

    $TempDir = Join-Path $env:TEMP ("bean-install-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $TempDir | Out-Null

    try {
        $ArchivePath = Join-Path $TempDir $ArchiveName
        $ShaPath = Join-Path $TempDir "$ArchiveName.sha256"
        $ExtractDir = Join-Path $TempDir "extract"

        Write-Host "Baixando bean $Tag ($Target)..."
        Invoke-WebRequest -Uri "$BaseUrl/$ArchiveName" -OutFile $ArchivePath -Headers @{ "User-Agent" = "bean-installer" } -UseBasicParsing
        Invoke-WebRequest -Uri "$BaseUrl/$ArchiveName.sha256" -OutFile $ShaPath -Headers @{ "User-Agent" = "bean-installer" } -UseBasicParsing

        Write-Host "Verificando integridade SHA-256..."
        $ShaLine = (Get-Content -Path $ShaPath -Raw).Trim()
        $ExpectedHash = ($ShaLine -split '\s+')[0].ToLowerInvariant()
        if ([string]::IsNullOrWhiteSpace($ExpectedHash)) {
            throw "Arquivo .sha256 inválido ou vazio: $ShaPath"
        }

        $ActualHash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($ExpectedHash -ne $ActualHash) {
            throw "Falha na verificação SHA-256! Esperado: $ExpectedHash | Obtido: $ActualHash"
        }

        Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force
        $ExtractedExe = Join-Path $ExtractDir "bean.exe"
        if (-not (Test-Path $ExtractedExe)) {
            throw "Executável 'bean.exe' não encontrado dentro do pacote $ArchiveName."
        }

        New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
        New-Item -ItemType Directory -Force -Path (Join-Path $BeanHome "jdks") | Out-Null
        New-Item -ItemType Directory -Force -Path (Join-Path $BeanHome "tools") | Out-Null
        New-Item -ItemType Directory -Force -Path (Join-Path $BeanHome "cache") | Out-Null

        $TargetExe = Join-Path $InstallDir "bean.exe"
        $OldExe = Join-Path $InstallDir "bean.exe.old"
        if (Test-Path $OldExe) {
            Remove-Item -Path $OldExe -Force -ErrorAction SilentlyContinue
        }
        if (Test-Path $TargetExe) {
            Move-Item -Path $TargetExe -Destination $OldExe -Force
        }
        Copy-Item -Path $ExtractedExe -Destination $TargetExe -Force

        $JdkCurrentBin = Join-Path (Join-Path $BeanHome "current") "bin"
        Add-ToUserPath -Directories @($InstallDir, $JdkCurrentBin)

        Write-Host ""
        Write-Host "bean $Tag instalado com sucesso em $TargetExe"
        Write-Host "Execute 'bean --version' para confirmar. Se necessário, abra um novo terminal."
    } finally {
        if (Test-Path $TempDir) {
            Remove-Item -Path $TempDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

Install-Bean @args
