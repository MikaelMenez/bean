use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use indicatif::{ProgressBar, ProgressStyle};
use tokio::sync::RwLock;

use crate::deps::cache::MavenCacheClient;
use crate::deps::coord::{GroupArtifact, MavenCoord};
use crate::deps::lockfile::{CURRENT_LOCKFILE_VERSION, LockedPackage, Lockfile};
use crate::deps::pom::{build_effective_properties, interpolate_properties, parse_pom};
use crate::error::BeanError;

const MAX_CONCURRENT_DOWNLOADS: usize = 16;

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Dependência raiz declarada em `Bean.toml` preservando a ordem de declaração.
#[derive(Debug, Clone)]
pub struct RootDependency {
    pub coord: MavenCoord,
    pub excludes: HashSet<GroupArtifact>,
}

#[derive(Debug, Clone)]
struct ManagedEntry {
    version: Option<String>,
    scope: Option<String>,
    exclusions: Vec<GroupArtifact>,
}

#[derive(Debug, Clone)]
struct EffectiveDep {
    coord: MavenCoord,
    scope: String,
    optional: bool,
    classifier: Option<String>,
    exclusions: Vec<GroupArtifact>,
}

#[derive(Debug, Clone)]
struct EffectivePom {
    packaging: String,
    repo_url: String,
    properties: HashMap<String, String>,
    managed: HashMap<GroupArtifact, ManagedEntry>,
    dependencies: Vec<EffectiveDep>,
}

#[derive(Debug, Clone)]
struct ResolvedNode {
    coord: MavenCoord,
    scope: String,
    packaging: String,
    repo_url: String,
    children: Vec<MavenCoord>,
}

#[derive(Clone, Default)]
struct PomRegistry {
    cache: Arc<RwLock<HashMap<MavenCoord, EffectivePom>>>,
}

impl PomRegistry {
    fn load_effective<'a>(
        &'a self,
        client: &'a MavenCacheClient,
        coord: &'a MavenCoord,
        ancestors: &'a mut HashSet<MavenCoord>,
    ) -> BoxFuture<'a, Result<EffectivePom, BeanError>> {
        Box::pin(async move {
            if let Some(cached) = self.cache.read().await.get(coord).cloned() {
                return Ok(cached);
            }

            if !ancestors.insert(coord.clone()) {
                return Err(BeanError::XmlParse {
                    context: coord.to_string(),
                    message: "Ciclo detectado na herança de POM (<parent> / BOM).".to_string(),
                });
            }

            let res = self.load_effective_uncached(client, coord, ancestors).await;
            ancestors.remove(coord);

            if let Ok(ref eff) = res {
                self.cache.write().await.insert(coord.clone(), eff.clone());
            }
            res
        })
    }

    async fn load_effective_uncached(
        &self,
        client: &MavenCacheClient,
        coord: &MavenCoord,
        ancestors: &mut HashSet<MavenCoord>,
    ) -> Result<EffectivePom, BeanError> {
        let (xml, repo_url) = client.fetch_pom_xml(coord).await?;
        let parsed = parse_pom(&xml, &coord.to_string())?;

        let parent_eff = if let Some(parent_ref) = &parsed.parent {
            let parent_coord = MavenCoord::try_new(
                &parent_ref.group_id,
                &parent_ref.artifact_id,
                &parent_ref.version,
            )?;
            Some(
                self.load_effective(client, &parent_coord, ancestors)
                    .await?,
            )
        } else {
            None
        };

        let properties = build_effective_properties(
            coord,
            &parsed,
            parent_eff.as_ref().map(|p| &p.properties),
        );

        let mut managed: HashMap<GroupArtifact, ManagedEntry> = parent_eff
            .as_ref()
            .map(|p| p.managed.clone())
            .unwrap_or_default();

        // Carrega BOMs (`scope=import`, `type=pom`) na ordem declarada.
        let mut bom_coords = Vec::new();
        for m in &parsed.dependency_management {
            let is_import = m
                .scope
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("import"));
            let is_pom = m
                .dep_type
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("pom"));
            if is_import && is_pom {
                let g = interpolate_properties(&m.group_id, &properties);
                let a = interpolate_properties(&m.artifact_id, &properties);
                if let Some(v_raw) = &m.version {
                    let v = interpolate_properties(v_raw, &properties);
                    bom_coords.push(MavenCoord::try_new(g, a, v)?);
                }
            }
        }

        let mut child_bom_managed: HashMap<GroupArtifact, ManagedEntry> = HashMap::new();
        for bom_coord in bom_coords {
            let bom = self.load_effective(client, &bom_coord, ancestors).await?;
            for (ga, entry) in bom.managed {
                child_bom_managed.entry(ga).or_insert(entry);
            }
        }
        // No Maven, <dependencyManagement> herdado do pai tem prioridade sobre BOMs importados no filho.
        for (ga, entry) in child_bom_managed {
            managed.entry(ga).or_insert(entry);
        }

        // Entradas locais em <dependencyManagement> sobrescrevem BOMs e pai.
        for m in &parsed.dependency_management {
            let is_import = m
                .scope
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("import"));
            if is_import {
                continue;
            }
            let g = interpolate_properties(&m.group_id, &properties);
            let a = interpolate_properties(&m.artifact_id, &properties);
            let ga = GroupArtifact {
                group: g,
                artifact: a,
            };
            let version = m
                .version
                .as_deref()
                .map(|v| interpolate_properties(v, &properties))
                .filter(|v| !v.is_empty());
            let scope = m
                .scope
                .as_deref()
                .map(|s| interpolate_properties(s, &properties))
                .filter(|s| !s.is_empty());
            let exclusions = m
                .exclusions
                .iter()
                .map(|ex| GroupArtifact {
                    group: interpolate_properties(&ex.group, &properties),
                    artifact: interpolate_properties(&ex.artifact, &properties),
                })
                .collect();

            managed.insert(
                ga,
                ManagedEntry {
                    version,
                    scope,
                    exclusions,
                },
            );
        }

        let mut dependencies: Vec<EffectiveDep> = parent_eff
            .as_ref()
            .map(|p| p.dependencies.clone())
            .unwrap_or_default();
        for dep in &parsed.dependencies {
            let g = interpolate_properties(&dep.group_id, &properties);
            let a = interpolate_properties(&dep.artifact_id, &properties);
            let ga = GroupArtifact {
                group: g.clone(),
                artifact: a.clone(),
            };
            let mgmt = managed.get(&ga);

            let raw_ver = dep
                .version
                .as_deref()
                .map(|v| interpolate_properties(v, &properties))
                .filter(|v| !v.is_empty())
                .or_else(|| mgmt.and_then(|m| m.version.clone()));

            let Some(version) = raw_ver else {
                eprintln!(
                    "Aviso: dependência {}:{} em {} não possui <version> nem gerenciamento; ignorando.",
                    g, a, coord
                );
                continue;
            };

            let scope = dep
                .scope
                .as_deref()
                .map(|s| interpolate_properties(s, &properties))
                .filter(|s| !s.is_empty())
                .or_else(|| mgmt.and_then(|m| m.scope.clone()))
                .unwrap_or_else(|| "compile".to_string())
                .to_ascii_lowercase();

            let mut exclusions: Vec<GroupArtifact> = dep
                .exclusions
                .iter()
                .map(|ex| GroupArtifact {
                    group: interpolate_properties(&ex.group, &properties),
                    artifact: interpolate_properties(&ex.artifact, &properties),
                })
                .collect();
            if let Some(m) = mgmt {
                for ex in &m.exclusions {
                    if !exclusions.contains(ex) {
                        exclusions.push(ex.clone());
                    }
                }
            }

            let effective_dep = EffectiveDep {
                coord: MavenCoord::try_new(g, a, normalize_version(&version))?,
                scope,
                optional: dep.optional,
                classifier: dep.classifier.clone(),
                exclusions,
            };
            if let Some(existing) = dependencies.iter_mut().find(|d| {
                d.coord.group == effective_dep.coord.group
                    && d.coord.artifact == effective_dep.coord.artifact
                    && d.classifier == effective_dep.classifier
            }) {
                *existing = effective_dep;
            } else {
                dependencies.push(effective_dep);
            }
        }

        Ok(EffectivePom {
            packaging: parsed
                .packaging
                .unwrap_or_else(|| "jar".to_string())
                .to_ascii_lowercase(),
            repo_url,
            properties,
            managed,
            dependencies,
        })
    }
}

/// Executa resolução transitiva BFS (*Nearest-Wins*), baixa POMs e JARs em paralelo (até 16) e retorna o `Lockfile`.
pub async fn resolve_and_lock(
    client: &MavenCacheClient,
    compile_roots: Vec<RootDependency>,
    dev_roots: Vec<RootDependency>,
) -> Result<Lockfile, BeanError> {
    let registry = PomRegistry::default();
    let mut resolved_map: HashMap<GroupArtifact, ResolvedNode> = HashMap::new();
    let mut expanded_states: HashSet<(GroupArtifact, Vec<GroupArtifact>)> = HashSet::new();

    // Fase 1: Grafo principal (`compile` / `runtime`).
    resolve_bfs_phase(
        client,
        &registry,
        compile_roots,
        "compile",
        &mut resolved_map,
        &mut expanded_states,
    )
    .await?;

    // Fase 2: Grafo de testes (`[dev-dependencies]`), sem sobrescrever versões já resolvidas em `compile`.
    resolve_bfs_phase(
        client,
        &registry,
        dev_roots,
        "test",
        &mut resolved_map,
        &mut expanded_states,
    )
    .await?;

    let winning_coords: HashMap<GroupArtifact, MavenCoord> = resolved_map
        .iter()
        .map(|(ga, node)| (ga.clone(), node.coord.clone()))
        .collect();

    let nodes: Vec<ResolvedNode> = resolved_map.into_values().collect();
    let jar_targets: Vec<&ResolvedNode> =
        nodes.iter().filter(|n| n.packaging != "pom").collect();

    let pb = if jar_targets.is_empty() {
        None
    } else {
        let bar = ProgressBar::new(jar_targets.len() as u64);
        bar.set_style(
            ProgressStyle::with_template(
                "{spinner:.green} {msg} [{elapsed_precise}] [{wide_bar:.cyan/blue}] {pos}/{len} JARs",
            )
            .unwrap_or_else(|_| ProgressStyle::default_bar())
            .progress_chars("=> "),
        );
        bar.enable_steady_tick(Duration::from_millis(100));
        bar.set_message("Sincronizando dependências Maven");
        Some(bar)
    };

    let pb_ref = pb.as_ref();
    let download_results: Vec<Result<(MavenCoord, String), BeanError>> =
        stream::iter(jar_targets.into_iter().map(|node| {
            let coord = node.coord.clone();
            let repo = node.repo_url.clone();
            async move {
                let (_path, sha256) = client
                    .ensure_jar_cached(&coord, Some(&repo), None, pb_ref)
                    .await?;
                Ok((coord, sha256))
            }
        }))
        .buffer_unordered(MAX_CONCURRENT_DOWNLOADS)
        .collect()
        .await;

    if let Some(bar) = pb {
        bar.finish_and_clear();
    }

    let mut sha_map: HashMap<MavenCoord, String> = HashMap::new();
    for res in download_results {
        let (coord, sha) = res?;
        sha_map.insert(coord, sha);
    }

    let mut packages = Vec::with_capacity(nodes.len());
    for node in nodes {
        let sha256 = sha_map.get(&node.coord).cloned().unwrap_or_default();
        let deps = node
            .children
            .into_iter()
            .map(|c| {
                winning_coords
                    .get(&c.group_artifact())
                    .unwrap_or(&c)
                    .to_string()
            })
            .collect();
        packages.push(LockedPackage {
            group: node.coord.group,
            artifact: node.coord.artifact,
            version: node.coord.version,
            scope: node.scope,
            sha256,
            repository: node.repo_url,
            dependencies: deps,
        });
    }

    let mut lockfile = Lockfile {
        version: CURRENT_LOCKFILE_VERSION,
        package: packages,
    };
    lockfile.normalize();
    Ok(lockfile)
}

async fn resolve_bfs_phase(
    client: &MavenCacheClient,
    registry: &PomRegistry,
    roots: Vec<RootDependency>,
    phase_scope: &str,
    resolved_map: &mut HashMap<GroupArtifact, ResolvedNode>,
    expanded_states: &mut HashSet<(GroupArtifact, Vec<GroupArtifact>)>,
) -> Result<(), BeanError> {
    if roots.is_empty() {
        return Ok(());
    }

    let mut current_level: Vec<(MavenCoord, HashSet<GroupArtifact>)> = roots
        .into_iter()
        .map(|r| (r.coord, r.excludes))
        .collect();

    while !current_level.is_empty() {
        let mut to_expand: Vec<(MavenCoord, HashSet<GroupArtifact>)> = Vec::new();
        let mut unique_poms: Vec<MavenCoord> = Vec::new();
        let mut seen_pom = HashSet::new();

        for (coord, excludes) in current_level {
            let ga = coord.group_artifact();

            // Nearest-Wins: o primeiro nó a alcançar `ga` fixa a versão vencedora.
            let winning_coord = match resolved_map.get(&ga) {
                Some(existing) => existing.coord.clone(),
                None => {
                    resolved_map.insert(
                        ga.clone(),
                        ResolvedNode {
                            coord: coord.clone(),
                            scope: phase_scope.to_string(),
                            packaging: "jar".to_string(),
                            repo_url: String::new(),
                            children: Vec::new(),
                        },
                    );
                    coord
                }
            };

            let mut sorted_ex: Vec<GroupArtifact> = excludes.iter().cloned().collect();
            sorted_ex.sort();
            if expanded_states.insert((ga, sorted_ex)) {
                if seen_pom.insert(winning_coord.clone()) {
                    unique_poms.push(winning_coord.clone());
                }
                to_expand.push((winning_coord, excludes));
            }
        }

        if to_expand.is_empty() {
            break;
        }

        // Busca todos os POMs do nível atual concorrentemente (`buffer_unordered(16)`).
        let fetched: Vec<Result<(MavenCoord, EffectivePom), BeanError>> =
            stream::iter(unique_poms.into_iter().map(|coord| async move {
                let mut ancestors = HashSet::new();
                let eff = registry
                    .load_effective(client, &coord, &mut ancestors)
                    .await?;
                Ok((coord, eff))
            }))
            .buffer_unordered(MAX_CONCURRENT_DOWNLOADS)
            .collect()
            .await;

        let mut level_poms: HashMap<MavenCoord, EffectivePom> = HashMap::new();
        for item in fetched {
            let (coord, eff) = item?;
            level_poms.insert(coord, eff);
        }

        let mut next_level: Vec<(MavenCoord, HashSet<GroupArtifact>)> = Vec::new();
        for (coord, path_excludes) in to_expand {
            let eff = &level_poms[&coord];
            let ga = coord.group_artifact();

            let mut eligible_children = Vec::new();
            for dep in &eff.dependencies {
                if dep.optional || dep.classifier.is_some() {
                    continue;
                }
                if dep.scope != "compile" && dep.scope != "runtime" {
                    continue;
                }
                let child_ga = dep.coord.group_artifact();
                if path_excludes.contains(&child_ga) {
                    continue;
                }

                let mut child_excludes = path_excludes.clone();
                for ex in &dep.exclusions {
                    child_excludes.insert(ex.clone());
                }
                eligible_children.push(dep.coord.clone());
                next_level.push((dep.coord.clone(), child_excludes));
            }

            if let Some(node) = resolved_map.get_mut(&ga) {
                node.packaging = eff.packaging.clone();
                node.repo_url = eff.repo_url.clone();
                for c in eligible_children {
                    if !node.children.contains(&c) {
                        node.children.push(c);
                    }
                }
            }
        }

        current_level = next_level;
    }

    Ok(())
}

/// Remove colchetes simples de faixas de versão fixas do Maven (`[2.18.1]` -> `2.18.1`).
fn normalize_version(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('[')
        && trimmed.ends_with(']')
        && !trimmed.contains(',')
        && trimmed.len() > 2
    {
        trimmed[1..trimmed.len() - 1].trim().to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::BeanPaths;
    use tempfile::tempdir;

    #[tokio::test]
    async fn resolves_nearest_wins_exclusions_and_cuts_cycles_from_cache() {
        let tmp = tempdir().unwrap();
        let paths = BeanPaths::from_root(tmp.path().join(".bean"));
        paths.ensure_layout().unwrap();

        // Pré-popula POMs e JARs no cache para testar resolução determinística offline.
        let write_cached_artifact = |g: &str, a: &str, v: &str, pom_xml: &str| {
            let c = MavenCoord::new(g, a, v);
            let pom_p = c.cache_pom_path(&paths.cache_poms_dir());
            std::fs::create_dir_all(pom_p.parent().unwrap()).unwrap();
            std::fs::write(&pom_p, pom_xml).unwrap();

            let jar_p = c.cache_jar_path(&paths.cache_jars_dir());
            std::fs::create_dir_all(jar_p.parent().unwrap()).unwrap();
            std::fs::write(&jar_p, format!("jar-{g}-{a}-{v}")).unwrap();
        };

        // A -> B:1.0 -> C:1.0 -> A (ciclo!) + D:2.0 (excluído)
        write_cached_artifact(
            "com.ex",
            "a",
            "1.0",
            r#"<project><groupId>com.ex</groupId><artifactId>a</artifactId><version>1.0</version>
            <dependencies>
              <dependency><groupId>com.ex</groupId><artifactId>b</artifactId><version>1.0</version></dependency>
              <dependency><groupId>com.ex</groupId><artifactId>d</artifactId><version>2.0</version></dependency>
            </dependencies></project>"#,
        );
        // B:1.0 -> C:1.0 e test-only Z (deve ser ignorado)
        write_cached_artifact(
            "com.ex",
            "b",
            "1.0",
            r#"<project><groupId>com.ex</groupId><artifactId>b</artifactId><version>1.0</version>
            <dependencies>
              <dependency><groupId>com.ex</groupId><artifactId>c</artifactId><version>1.0</version></dependency>
              <dependency><groupId>com.ex</groupId><artifactId>z</artifactId><version>9.9</version><scope>test</scope></dependency>
            </dependencies></project>"#,
        );
        // C:1.0 -> A:1.0 (ciclo) e C:2.0 direto na raiz deve vencer por Nearest-Wins!
        write_cached_artifact(
            "com.ex",
            "c",
            "1.0",
            r#"<project><groupId>com.ex</groupId><artifactId>c</artifactId><version>1.0</version>
            <dependencies>
              <dependency><groupId>com.ex</groupId><artifactId>a</artifactId><version>1.0</version></dependency>
            </dependencies></project>"#,
        );
        write_cached_artifact(
            "com.ex",
            "c",
            "2.0",
            r#"<project><groupId>com.ex</groupId><artifactId>c</artifactId><version>2.0</version></project>"#,
        );
        write_cached_artifact(
            "com.ex",
            "d",
            "2.0",
            r#"<project><groupId>com.ex</groupId><artifactId>d</artifactId><version>2.0</version></project>"#,
        );

        let client = MavenCacheClient::new(paths, &[]).unwrap();
        let mut a_excludes = HashSet::new();
        a_excludes.insert(GroupArtifact::parse("com.ex:d").unwrap());

        let roots = vec![
            RootDependency {
                coord: MavenCoord::new("com.ex", "a", "1.0"),
                excludes: a_excludes,
            },
            RootDependency {
                coord: MavenCoord::new("com.ex", "c", "2.0"),
                excludes: HashSet::new(),
            },
        ];

        let lock = resolve_and_lock(&client, roots, vec![]).await.unwrap();
        let map: HashMap<_, _> = lock
            .package
            .iter()
            .map(|p| (p.group_artifact(), p))
            .collect();

        // Nearest-Wins: C:2.0 na profundidade 0 vence C:1.0 na profundidade 2.
        assert_eq!(
            map[&GroupArtifact::parse("com.ex:c").unwrap()].version,
            "2.0"
        );
        // Exclusão de D propagada.
        assert!(!map.contains_key(&GroupArtifact::parse("com.ex:d").unwrap()));
        // Escopo `test` transitivo Z ignorado.
        assert!(!map.contains_key(&GroupArtifact::parse("com.ex:z").unwrap()));
        // A e B presentes sem loop infinito.
        assert!(map.contains_key(&GroupArtifact::parse("com.ex:a").unwrap()));
        assert!(map.contains_key(&GroupArtifact::parse("com.ex:b").unwrap()));

        // O lockfile gerado após conflito Nearest-Wins deve estar consistente com o manifesto.
        let mut deps = std::collections::BTreeMap::new();
        deps.insert(
            "com.ex:a".to_string(),
            crate::project::DependencySpec::Detailed(crate::project::DetailedDependency {
                version: "1.0".to_string(),
                excludes: vec!["com.ex:d".to_string()],
                optional: false,
            }),
        );
        deps.insert(
            "com.ex:c".to_string(),
            crate::project::DependencySpec::Simple("2.0".to_string()),
        );
        let manifest = crate::project::Manifest {
            dependencies: deps,
            ..Default::default()
        };
        assert!(lock.is_synced_with(&manifest));
    }

    #[tokio::test]
    async fn inherits_parent_dependencies_and_parent_dep_mgmt_beats_child_bom() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = BeanPaths::from_root(tmp.path().to_path_buf());
        let client = MavenCacheClient::new(paths.clone(), &[]).unwrap();

        let poms = [
            (
                "com.ex",
                "parent",
                "1.0",
                r#"<project>
                    <dependencyManagement>
                        <dependencies>
                            <dependency><groupId>com.ex</groupId><artifactId>managed-lib</artifactId><version>1.0</version></dependency>
                        </dependencies>
                    </dependencyManagement>
                    <dependencies>
                        <dependency><groupId>com.ex</groupId><artifactId>inherited-lib</artifactId><version>1.0</version></dependency>
                    </dependencies>
                </project>"#,
            ),
            (
                "com.ex",
                "bom",
                "1.0",
                r#"<project><packaging>pom</packaging>
                    <dependencyManagement>
                        <dependencies>
                            <dependency><groupId>com.ex</groupId><artifactId>managed-lib</artifactId><version>2.0</version></dependency>
                        </dependencies>
                    </dependencyManagement>
                </project>"#,
            ),
            (
                "com.ex",
                "child",
                "1.0",
                r#"<project>
                    <parent><groupId>com.ex</groupId><artifactId>parent</artifactId><version>1.0</version></parent>
                    <dependencyManagement>
                        <dependencies>
                            <dependency><groupId>com.ex</groupId><artifactId>bom</artifactId><version>1.0</version><type>pom</type><scope>import</scope></dependency>
                        </dependencies>
                    </dependencyManagement>
                    <dependencies>
                        <dependency><groupId>com.ex</groupId><artifactId>managed-lib</artifactId></dependency>
                    </dependencies>
                </project>"#,
            ),
            ("com.ex", "inherited-lib", "1.0", "<project></project>"),
            ("com.ex", "managed-lib", "1.0", "<project></project>"),
            ("com.ex", "managed-lib", "2.0", "<project></project>"),
        ];

        for (g, a, v, xml) in poms {
            let c = MavenCoord::new(g, a, v);
            let pom_p = c.cache_pom_path(&paths.cache_poms_dir());
            std::fs::create_dir_all(pom_p.parent().unwrap()).unwrap();
            std::fs::write(&pom_p, xml).unwrap();
            if a != "parent" && a != "bom" {
                let jar_p = c.cache_jar_path(&paths.cache_jars_dir());
                std::fs::create_dir_all(jar_p.parent().unwrap()).unwrap();
                std::fs::write(&jar_p, b"jar").unwrap();
            }
        }

        let roots = vec![RootDependency {
            coord: MavenCoord::new("com.ex", "child", "1.0"),
            excludes: HashSet::new(),
        }];
        let lock = resolve_and_lock(&client, roots, vec![])
            .await
            .unwrap();
        let map: HashMap<GroupArtifact, _> = lock
            .package
            .iter()
            .map(|p| (p.group_artifact(), p))
            .collect();

        // Dependência declarada no POM pai deve ser herdada.
        assert!(map.contains_key(&GroupArtifact::parse("com.ex:inherited-lib").unwrap()));
        // dependencyManagement do pai (1.0) deve vencer o BOM importado no filho (2.0).
        assert_eq!(
            map[&GroupArtifact::parse("com.ex:managed-lib").unwrap()].version,
            "1.0"
        );
    }
}
