// =============================================================================
// Plik: addon/bundled.rs
// Opis: Obsluga wbudowanych addonow - osadzonych w binarce przez build.rs.
//       Automatycznie instaluje lub aktualizuje bundled addony przy starcie
//       aplikacji (Router, Desktop, Mobile).
// =============================================================================

use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::Result;
use sha2::{Digest, Sha256};
use tentaflow_addon_wasm_check as check;
use tentaflow_sdk_spec::protocol::ui::panel::{ClientModuleRef, ClientUnavailable};
use tracing::{error, info};

use crate::db::DbPool;

// Wlacz wygenerowany plik z osadzonymi addonami
include!(concat!(env!("OUT_DIR"), "/bundled_addons.rs"));

// =============================================================================
// Instalacja wbudowanych addonow
// =============================================================================

/// Reconcile wbudowanych addonow przy starcie. CATALOG-ONLY: materializuje
/// kazdy bundled pakiet (szablon) na dysk i wpisuje wersje do katalogu
/// `addon_packages`. NIE tworzy instancji - te user instaluje z katalogu
/// (`lifecycle::install_instance`), kazda do wlasnego addon_id + danych.
///
/// Dodatkowo czysci pozostalosci sprzed splitu pakiet/instancja (gdy bundled
/// addony byly auto-instalowane wprost do `addons`) - patrz
/// [`prune_pre_split_bundled_installs`].
pub fn install_bundled_addons(db: &DbPool) -> Result<()> {
    if BUNDLED_ADDONS.is_empty() {
        info!("Brak wbudowanych addonow do zainstalowania");
        return Ok(());
    }

    info!(
        "Reconcile {} wbudowanych pakietow do katalogu (WASM total: {} bytes)...",
        BUNDLED_ADDONS.len(),
        BUNDLED_ADDONS
            .iter()
            .map(|a| a.wasm_bytes.len())
            .sum::<usize>()
    );

    std::fs::create_dir_all(packages_root())
        .map_err(|e| anyhow::anyhow!("Nie udało się utworzyć katalogu pakietów addonów: {e}"))?;

    let mut reconciled: std::collections::HashSet<String> = std::collections::HashSet::new();
    for addon in BUNDLED_ADDONS {
        match install_single_bundled_addon(addon, db) {
            Ok(package_id) => {
                reconciled.insert(package_id);
            }
            Err(e) => {
                error!("Blad reconcile wbudowanego pakietu '{}': {}", addon.id, e);
                // Kontynuuj z nastepnym addonem - nie przerywaj calego procesu
            }
        }
    }

    // Prune tylko pakietow, ktorych katalog faktycznie sie odswiezyl - inaczej
    // mozna by usunac legacy instalacje zanim szablon trafi do katalogu, czyniac
    // reinstall niemozliwym.
    prune_pre_split_bundled_installs(db, &reconciled);
    if reconciled.contains("notes") {
        super::lifecycle::retired::reconcile(db, None);
    }

    Ok(())
}

/// Reconcile native app packages into the catalog at boot. CATALOG-ONLY, the
/// exact mirror of [`install_bundled_addons`]: materializes `manifest.toml`
/// under `packages/{id}/{version}/` and upserts the `addon_packages` row with
/// `source = 'native'`. Instance lifecycle is a separate platform path.
pub fn install_native_packages(db: &DbPool) -> Result<()> {
    std::fs::create_dir_all(packages_root())
        .map_err(|e| anyhow::anyhow!("Nie udało się utworzyć katalogu pakietów addonów: {e}"))?;

    // Native core applications share the package catalog with WASM addons
    // (app-platform); the code lives in core, so the "bundle" is the manifest
    // alone.
    for hooks in crate::addon::native_apps::REGISTRY {
        let Some(name) = hooks.catalog_name else {
            continue;
        };
        if let Err(e) = install_single_native_package(db, name, hooks.manifest) {
            error!("Blad reconcile natywnego pakietu '{}': {}", name, e);
            // Continue with the next package - one broken manifest must not
            // hide the rest of the native catalog.
        }
    }
    Ok(())
}

fn install_single_native_package(db: &DbPool, name: &str, manifest_toml: &str) -> Result<String> {
    let manifest = crate::addon::lifecycle::parse_manifest_toml(manifest_toml)?;
    if !manifest.is_native() {
        anyhow::bail!(
            "pakiet '{}' zarejestrowany jako natywny, ale manifest nie ma runtime = \"native\"",
            name
        );
    }
    // The package id becomes a path segment of the instance data dir, so it
    // must satisfy the stricter fs containment rule, not just the manifest one.
    crate::addon::fs_sandbox::validate_addon_id(&manifest.addon_id)
        .map_err(|e| anyhow::anyhow!("native package id '{}': {e:?}", manifest.addon_id))?;

    let dir = package_dir(&manifest.addon_id, &manifest.version);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("manifest.toml"), manifest_toml)
        .map_err(|e| anyhow::anyhow!("Nie udało się zapisać manifest.toml: {e}"))?;

    let hash = {
        let mut hasher = Sha256::new();
        hasher.update(manifest_toml.as_bytes());
        hex::encode(hasher.finalize())
    };
    crate::db::repository::upsert_addon_package(
        db,
        &manifest.addon_id,
        &manifest.version,
        name,
        manifest_toml,
        &hash,
        "native",
    )?;
    info!(
        "Pakiet natywny '{}' v{} dostepny w katalogu",
        manifest.addon_id, manifest.version
    );
    Ok(manifest.addon_id)
}

/// Jednorazowa migracja przejsciowa: usuwa pozostalosci sprzed splitu
/// pakiet/instancja. Przed splitem bundled addony byly instalowane wprost do
/// tabeli `addons` z `addon_id == <id pakietu>` (bez sufiksu instancji). W nowym
/// modelu bundled to TYLKO katalog - wiec taki wiersz usuwamy wraz z danymi
/// scoped (per-instancyjny SQLite/katalog + config/flow). Instancje uzytkownika
/// (`<id pakietu>-<hex>`) nie pasuja do warunku i pozostaja nietkniete.
///
/// Best-effort: blad jednej instancji nie przerywa reszty. `reconciled` to
/// pakiety, ktorych katalog sie odswiezyl w tym starcie - tylko ich dotykamy.
fn prune_pre_split_bundled_installs(db: &DbPool, reconciled: &std::collections::HashSet<String>) {
    for package_id in reconciled {
        // Defensywnie: bundled id NIE moze wygladac jak instancja (`<base>-<8hex>`),
        // inaczej skasowalibysmy realna instancje uzytkownika o tym ksztalcie.
        if looks_like_instance_id(package_id) {
            continue;
        }
        // Pre-split sygnatura: zainstalowany addon o addon_id DOKLADNIE rownym id
        // pakietu. Instancje maja sufiks `-<hex>`, wiec nigdy tu nie wpadaja.
        match crate::db::repository::get_addon(db, package_id) {
            Ok(Some(_)) => match crate::addon::lifecycle::uninstall_instance(package_id, db) {
                Ok(()) => info!(
                    "Migracja pakiet/instancja: usunieto pre-split instalacje bundled '{}' \
                         (teraz dostepna tylko w katalogu)",
                    package_id
                ),
                Err(e) => error!(
                    "Nie udalo sie usunac pre-split instalacji bundled '{}': {}",
                    package_id, e
                ),
            },
            Ok(None) => {}
            Err(e) => error!(
                "Blad sprawdzania pre-split instalacji '{}': {}",
                package_id, e
            ),
        }
    }
}

/// True gdy id ma ksztalt instancji `<base>-<8 hex>` (sufiks z
/// `unique_instance_id`). Bundled package id (np. `company-lookup`) nie pasuje -
/// jego ostatni segment nie jest dokladnie 8 znakami hex.
fn looks_like_instance_id(id: &str) -> bool {
    match id.rsplit_once('-') {
        Some((base, suffix)) => {
            !base.is_empty() && suffix.len() == 8 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
        }
        None => false,
    }
}

/// Reconcile pojedynczego bundled pakietu do katalogu. Zwraca jego `package_id`
/// (potrzebny, by prune dotykal tylko pakietow, ktorych katalog faktycznie sie
/// odswiezyl).
fn install_single_bundled_addon(addon: &BundledAddon, db: &DbPool) -> Result<String> {
    // Parsuj manifest - wyciagnij addon_id i wersje
    let (addon_id, bundled_version) = match parse_addon_id_and_version(addon.manifest_toml) {
        Ok(v) => v,
        Err(e) => {
            error!("Nie udalo sie sparsowac manifest.toml dla '{}': {}\nManifest (pierwsze 200 znakow): {}", addon.id, e, &addon.manifest_toml[..addon.manifest_toml.len().min(200)]);
            return Err(anyhow::anyhow!(
                "Nie udało się sparsować manifest.toml: {e}"
            ));
        }
    };

    validate_bundle(addon)?;
    let bundle_hash = compute_bundle_hash(addon);

    // Reconciler jest CATALOG-ONLY: materializuje pakiet (szablon) na dysku w
    // wersjonowanym ukladzie packages/{id}/{version}/ i wpisuje wersje do
    // katalogu `addon_packages`. NIE tworzy ani nie aktualizuje zadnej instancji
    // - instancje instaluje/aktualizuje user (lifecycle::install_instance /
    // update_instance). Dzieki temu kazda instancja przypina wlasna wersje i
    // aktualizuje sie niezaleznie (test przed prod).
    let dir = package_dir(&addon_id, &bundled_version);
    write_bundled_addon_files(&dir, addon)?;
    crate::db::repository::upsert_addon_package(
        db,
        &addon_id,
        &bundled_version,
        addon.name,
        addon.manifest_toml,
        &bundle_hash,
        "bundled",
    )?;
    info!(
        "Pakiet wbudowany '{}' v{} dostepny w katalogu",
        addon_id, bundled_version
    );

    Ok(addon_id)
}

fn write_bundled_addon_files(addon_dir: &std::path::Path, addon: &BundledAddon) -> Result<()> {
    std::fs::create_dir_all(&addon_dir)?;

    std::fs::write(addon_dir.join("addon.wasm"), addon.wasm_bytes)
        .map_err(|e| anyhow::anyhow!("Nie udało się zapisać pliku WASM: {e}"))?;

    std::fs::write(addon_dir.join("manifest.toml"), addon.manifest_toml)
        .map_err(|e| anyhow::anyhow!("Nie udało się zapisać manifest.toml: {e}"))?;

    if !addon.skill_md.is_empty() {
        std::fs::write(addon_dir.join("SKILL.md"), addon.skill_md).ok();
    }
    if !addon.description_md.is_empty() {
        std::fs::write(addon_dir.join("DESCRIPTION.md"), addon.description_md).ok();
    }
    if !addon.blocks_json.is_empty() {
        std::fs::write(addon_dir.join("blocks.json"), addon.blocks_json).ok();
    }
    write_bundled_migrations(addon_dir, addon)?;
    write_bundled_flows(addon_dir, addon)?;
    write_bundled_i18n(addon_dir, addon)?;
    Ok(())
}

/// Materializes the translation tables, dropping a table the binary no
/// longer ships so the loader cannot serve it.
fn write_bundled_i18n(addon_dir: &std::path::Path, addon: &BundledAddon) -> Result<()> {
    let i18n_dir = addon_dir.join(crate::addon::i18n_tables::I18N_DIR);
    let _ = std::fs::remove_dir_all(&i18n_dir);
    if addon.i18n.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(&i18n_dir)
        .map_err(|e| anyhow::anyhow!("Nie udało się utworzyć katalogu i18n addonu: {e}"))?;
    for (name, content) in addon.i18n {
        std::fs::write(i18n_dir.join(name), content)
            .map_err(|e| anyhow::anyhow!("Nie udało się zapisać tłumaczeń addonu '{name}': {e}"))?;
    }
    Ok(())
}

// =============================================================================
// Parsowanie manifestu - minimalne wyciagniecie addon_id i version
// =============================================================================

/// Parsuje manifest.toml i zwraca (addon_id, version).
/// Obsluguje dwa formaty manifestu:
/// - Nowy: [addon] id = "..." version = "..."
/// - Stary: addon_id = "..." version = "..."
fn parse_addon_id_and_version(manifest_toml: &str) -> Result<(String, String)> {
    let parsed: toml::Value = toml::from_str(manifest_toml)
        .map_err(|e| anyhow::anyhow!("Niepoprawny format manifest.toml: {e}"))?;

    // Nowy format: [addon] id = "...", version = "..."
    if let Some(addon_section) = parsed.get("addon") {
        let id = addon_section
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Brak pola addon.id w manifest.toml"))?;

        let version = addon_section
            .get("version")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Brak pola addon.version w manifest.toml"))?;

        return Ok((id.to_string(), version.to_string()));
    }

    // Stary format: addon_id = "...", version = "..."
    let id = parsed
        .get("addon_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Brak pola addon_id ani addon.id w manifest.toml"))?;

    let version = parsed
        .get("version")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Brak pola version w manifest.toml"))?;

    Ok((id.to_string(), version.to_string()))
}

fn validate_bundle(addon: &BundledAddon) -> Result<()> {
    check::validate_server(addon.wasm_bytes, addon.server_fns_cbor)?;
    match check::client_memory_mb(addon.manifest_toml)? {
        Some(limit) => {
            check::validate_client(addon.client_wasm_bytes, addon.client_fns_cbor, limit)
        }
        None => {
            anyhow::ensure!(
                addon.client_wasm_bytes.is_empty() && addon.client_fns_cbor.is_empty(),
                "client artifacts without [client]"
            );
            Ok(())
        }
    }
}

pub struct LocalBundle {
    id: String,
    version: String,
    pub(crate) hash: String,
    pub addon: &'static BundledAddon,
    derived_root: PathBuf,
    derived: parking_lot::Mutex<Option<DerivedClient>>,
}

pub(crate) fn local_packages() -> &'static [LocalBundle] {
    static PACKAGES: OnceLock<Vec<LocalBundle>> = OnceLock::new();
    PACKAGES.get_or_init(|| {
        let packages = BUNDLED_ADDONS.iter();
        #[cfg(test)]
        let packages = packages.chain(std::iter::once(server_fixture()));
        packages
            .filter_map(|addon| {
                LocalBundle::new(addon, packages_root().with_file_name("addon-derived")).ok()
            })
            .collect()
    })
}

pub(super) fn local_bundle(id: &str, version: &str) -> Option<&'static BundledAddon> {
    local_packages()
        .iter()
        .find(|b| b.id == id && b.version == version)
        .map(|b| b.addon)
}

pub(super) fn validate_executor<'a>(
    bundle: Option<&'a BundledAddon>,
    bytes: &[u8],
) -> Result<Option<&'a BundledAddon>> {
    let server = bundle.filter(|b| !b.server_fns_cbor.is_empty());
    if let Some(addon) = server {
        if Sha256::digest(bytes) != Sha256::digest(addon.wasm_bytes) {
            check::validate_server_without_rpc(bytes)?;
            return Ok(None);
        }
    }
    check::validate_server(bytes, server.map_or(&[][..], |b| b.server_fns_cbor))?;
    Ok(server)
}

/// Read identity and approval in the same SQLite snapshot. The catalog can
/// change independently and cannot confer approval on an instance.
fn instance_package<'a>(
    db: &DbPool,
    addon_id: &str,
    packages: &'a [LocalBundle],
) -> Result<Option<(&'a LocalBundle, String)>> {
    let conn = db.read().map_err(|e| anyhow::anyhow!("{e}"))?;
    let (id, version, approved): (String, String, String) = conn.query_row(
        "SELECT package_id, package_version, installed_bundle_hash FROM addons WHERE addon_id=?1",
        [addon_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    drop(conn);
    Ok(packages
        .iter()
        .find(|b| b.id == id && b.version == version)
        .map(|package| (package, approved)))
}

pub fn client_code_admitted(db: &DbPool, addon_id: &str) -> Result<Option<&'static LocalBundle>> {
    admitted_package(db, addon_id, local_packages())
}

fn admitted_package<'a>(
    db: &DbPool,
    addon_id: &str,
    packages: &'a [LocalBundle],
) -> Result<Option<&'a LocalBundle>> {
    let Some((package, approved)) = instance_package(db, addon_id, packages)? else {
        return Ok(None);
    };
    if package.addon.client_wasm_bytes.is_empty() && package.addon.server_fns_cbor.is_empty() {
        return Ok(None);
    }
    package.require_approval(&approved)?;
    Ok(Some(package))
}

pub(crate) type PanelClient = Option<Result<ClientModuleRef, ClientUnavailable>>;

struct DerivedClient {
    bytes: std::sync::Arc<[u8]>,
    hash: [u8; 32],
    memory_mb: u16,
}

impl LocalBundle {
    fn new(addon: &'static BundledAddon, derived_root: PathBuf) -> Result<Self> {
        let (id, version) = parse_addon_id_and_version(addon.manifest_toml)?;
        Ok(Self {
            id,
            version,
            hash: compute_bundle_hash(addon),
            addon,
            derived_root,
            derived: Default::default(),
        })
    }

    fn require_approval(&self, approved: &str) -> Result<()> {
        anyhow::ensure!(
            !approved.is_empty() && approved == self.hash,
            "client code not admitted"
        );
        Ok(())
    }

    fn derived(&self) -> Result<parking_lot::MappedMutexGuard<'_, DerivedClient>> {
        let mut cache = self.derived.lock();
        if cache.is_none() {
            let memory_mb = check::client_memory_mb(self.addon.manifest_toml)?
                .ok_or_else(|| anyhow::anyhow!("missing client configuration"))?;
            let source = self.addon.client_wasm_bytes;
            let bytes = check::instrument_fuel(source, self.addon.client_fns_cbor, memory_mb)?;
            let dir = self
                .derived_root
                .join(hex::encode(Sha256::digest(source)))
                .join(check::INSTRUMENTER_VERSION.to_string());
            std::fs::create_dir_all(&dir)?;
            let path = dir.join("client.wasm");
            // Disk is only an output. A previous run's file never authorizes or supplies code.
            if !std::fs::read(&path).is_ok_and(|prior| prior == bytes) {
                std::fs::write(path, &bytes)?;
            }
            *cache = Some(DerivedClient {
                hash: Sha256::digest(&bytes).into(),
                bytes: bytes.into(),
                memory_mb,
            });
        }
        Ok(parking_lot::MutexGuard::map(cache, |value| {
            value.as_mut().unwrap()
        }))
    }
}

pub(crate) fn panel_client(
    db: &DbPool,
    addon_id: &str,
    generation: u64,
    packages: &[LocalBundle],
) -> PanelClient {
    use super::permissions::{approved_local_capabilities, approved_local_kinds, LocalActionKind};
    use tentaflow_sdk_spec::protocol::ui::handler::LocalAction;
    use tentaflow_sdk_spec::protocol::ui::{
        client_module::{decode_client_fns, decode_server_fns},
        panel::ServerFnInfo,
    };
    // NotAdmitted requires a known client declaration. An unknown instance
    // or a server-only package cannot supply either shell field.
    let (package, approved_hash) = instance_package(db, addon_id, packages).ok()??;
    if package.addon.client_wasm_bytes.is_empty() {
        return None;
    }
    let build = || -> Result<ClientModuleRef> {
        package.require_approval(&approved_hash)?;
        let addon = package.addon;
        let declaration = super::lifecycle::parse_manifest_toml(addon.manifest_toml)?;
        let approved = approved_local_capabilities(addon_id);
        let allowed = approved_local_kinds(declaration.local_capabilities.as_deref(), |kind| {
            approved.contains(&kind)
        });
        let local_caps = LocalAction::META
            .variants
            .iter()
            .filter(|v| {
                LocalActionKind::from_discriminant(v.discriminant)
                    .is_some_and(|k| allowed.contains(&k))
            })
            .map(|v| u32::from(v.discriminant))
            .collect();
        let client = package.derived()?;
        let reference = ClientModuleRef {
            generation,
            local_caps,
            wire_rev: check::WIRE_REV,
            size: client.bytes.len() as u32,
            sha256: tentaflow_sdk_spec::protocol::ids::Hash32::from_bytes(client.hash),
            max_memory_mb: client.memory_mb,
            client_fns: decode_client_fns(addon.client_fns_cbor)?
                .into_iter()
                .map(|f| f.name)
                .collect(),
            server_fns: decode_server_fns(addon.server_fns_cbor)?
                .into_iter()
                .map(|f| ServerFnInfo {
                    name: f.name,
                    lane: f.lane,
                    mutates: f.mutates,
                    max_arg_bytes: f.max_arg_bytes,
                    max_reply_bytes: f.max_reply_bytes,
                })
                .collect(),
        };
        reference.validate().map_err(anyhow::Error::msg)?;
        Ok(reference)
    };
    Some(build().map_err(|e| {
        tracing::warn!(addon=addon_id,error=%e,"client module unavailable");
        ClientUnavailable::NotAdmitted
    }))
}

pub(crate) fn client_module(
    db: &DbPool,
    addon_id: &str,
    hash: &[u8],
    packages: &[LocalBundle],
) -> Option<std::sync::Arc<[u8]>> {
    let package = admitted_package(db, addon_id, packages).ok()??;
    let bytes = {
        let module = package.derived().ok()?;
        if hash != module.hash {
            return None;
        }
        module.bytes.clone()
    };
    // First use may spend time instrumenting while sync replaces the instance.
    let current = admitted_package(db, addon_id, packages).ok()??;
    std::ptr::eq(current, package).then_some(bytes)
}

fn compute_bundle_hash(addon: &BundledAddon) -> String {
    let mut hasher = Sha256::new();
    hash_chunk(&mut hasher, b"addon.wasm", addon.wasm_bytes);
    hash_chunk(&mut hasher, b"server_fns.cbor", addon.server_fns_cbor);
    hash_chunk(&mut hasher, b"client.wasm", addon.client_wasm_bytes);
    hash_chunk(&mut hasher, b"client_fns.cbor", addon.client_fns_cbor);
    hash_chunk(
        &mut hasher,
        b"manifest.toml",
        addon.manifest_toml.as_bytes(),
    );
    hash_chunk(&mut hasher, b"SKILL.md", addon.skill_md.as_bytes());
    hash_chunk(
        &mut hasher,
        b"DESCRIPTION.md",
        addon.description_md.as_bytes(),
    );
    hash_chunk(&mut hasher, b"blocks.json", addon.blocks_json.as_bytes());
    for (name, sql) in addon.migrations {
        hash_chunk(&mut hasher, name.as_bytes(), sql.as_bytes());
    }
    for (name, content) in addon.flows {
        hash_chunk(&mut hasher, name.as_bytes(), content.as_bytes());
    }
    // Translations are part of what the operator approves: a changed text
    // changes the hash and needs a new approval like any other file.
    for (name, content) in addon.i18n {
        let path = format!("{}/{name}", crate::addon::i18n_tables::I18N_DIR);
        hash_chunk(&mut hasher, path.as_bytes(), content.as_bytes());
    }
    hex::encode(hasher.finalize())
}

fn write_bundled_migrations(addon_dir: &std::path::Path, addon: &BundledAddon) -> Result<()> {
    if addon.migrations.is_empty() {
        return Ok(());
    }
    let migrations_dir = addon_dir.join("migrations");
    std::fs::create_dir_all(&migrations_dir)
        .map_err(|e| anyhow::anyhow!("Nie udało się utworzyć katalogu migracji addonu: {e}"))?;
    for (name, sql) in addon.migrations {
        std::fs::write(migrations_dir.join(name), sql)
            .map_err(|e| anyhow::anyhow!("Nie udało się zapisać migracji addonu '{name}': {e}"))?;
    }
    Ok(())
}

fn write_bundled_flows(addon_dir: &std::path::Path, addon: &BundledAddon) -> Result<()> {
    if addon.flows.is_empty() {
        return Ok(());
    }
    let flows_dir = addon_dir.join("flows");
    std::fs::create_dir_all(&flows_dir)
        .map_err(|e| anyhow::anyhow!("Nie udało się utworzyć katalogu flows addonu: {e}"))?;
    for (name, content) in addon.flows {
        std::fs::write(flows_dir.join(name), content)
            .map_err(|e| anyhow::anyhow!("Nie udało się zapisać flow addonu '{name}': {e}"))?;
    }
    Ok(())
}

fn hash_chunk(hasher: &mut Sha256, name: &[u8], bytes: &[u8]) {
    hasher.update((name.len() as u64).to_le_bytes());
    hasher.update(name);
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

// =============================================================================
// Sciezka do katalogu wbudowanych addonow
// =============================================================================

/// Bazowy katalog danych dla store'u pakietow. Ustawiany raz przy boocie przez
/// binarke (set_packages_base). `dirs::data_dir()` (default) NIE wskazuje
/// sandboxa na iOS/Android, dlatego mobile/desktop/main wstrzykuja swoj wlasny
/// katalog danych - pakiety leza wtedy obok bazy i zawsze w zapisywalnym miejscu.
static PACKAGES_BASE: OnceLock<PathBuf> = OnceLock::new();

/// Ustawia bazowy katalog danych store'u pakietow. Wolac RAZ przy boocie, PRZED
/// `install_bundled_addons` i startem runtime addonow. Idempotentne (kolejne
/// wywolania ignorowane). Bez ustawienia uzywany jest fallback `dirs::data_dir()`
/// (zachowanie dla testow / starych sciezek).
pub fn set_packages_base(base: PathBuf) {
    let _ = PACKAGES_BASE.set(base);
}

/// Korzen katalogu pakietow addonow (szablonow) na dysku: `<base>/packages/`.
/// Kazdy pakiet ma podkatalog `{package_id}/{version}/` z addon.wasm +
/// manifest.toml + migrations/. Wersjonowanie pozwala instancjom przypiac
/// konkretna wersje.
pub fn packages_root() -> PathBuf {
    PACKAGES_BASE
        .get()
        .cloned()
        .unwrap_or_else(|| {
            dirs::data_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("tentaflow-ai")
        })
        .join("packages")
}

/// Sciezka do konkretnej wersji pakietu: `packages/{package_id}/{version}/`.
pub fn package_dir(package_id: &str, version: &str) -> PathBuf {
    packages_root().join(package_id).join(version)
}

// =============================================================================
// Testy
// =============================================================================

#[cfg(test)]
fn server_fixture() -> &'static BundledAddon {
    static WASM: OnceLock<Vec<u8>> = OnceLock::new();
    static SERVER: OnceLock<BundledAddon> = OnceLock::new();
    SERVER.get_or_init(|| BundledAddon {
        id: "server",
        name: "Server",
        manifest_toml: "[addon]\nid='server'\nname='Server'\nversion='1.0.0'",
        wasm_bytes: WASM.get_or_init(|| {
            let wat = r#"(module
                (import "wasi_snapshot_preview1" "poll_oneoff" (func $poll (param i32 i32 i32 i32) (result i32)))
                (import "tentaflow" "storage_get" (func $read (param i32 i32 i32 i32 i32) (result i32)))
                (import "tentaflow" "call_context_v1" (func $context (param i32 i32 i32) (result i32)))
                (memory (export "memory") 1)
                (global $busy (mut i32) (i32.const 0))
                ;; Audited reads let SQLite interleave revocation at exact guest boundaries.
                (data (i32.const 128) "allocsave")
                (func $read_key (param $ptr i32) (param $len i32)
                    (drop (call $read (local.get $ptr) (local.get $len) (i32.const 256) (i32.const 128) (i32.const 400))))
                (func (export "alloc") (param i32) (result i32)
                    (if (global.get $busy) (then unreachable))
                    (global.set $busy (i32.const 1))
                    (call $read_key (i32.const 128) (i32.const 5))
                    i32.const 4096)
                (func (export "dealloc") (param i32 i32)
                    (if (i32.eq (i32.load8_u (i32.const 4100)) (i32.const 4)) (then unreachable))
                    (global.set $busy (i32.const 0)))
                (func (export "tf_srv__save") (param $args i32) (param i32) (param $out i32)
                    (param $cap i32) (param $len i32) (result i32)
                    (if (i32.ne (local.get $cap) (i32.const 128)) (then unreachable))
                    (if (i32.eq (i32.load8_u (local.get $args)) (i32.const 2)) (then (return (i32.const 3))))
                    (if (i32.eq (i32.load8_u (local.get $args)) (i32.const 3)) (then unreachable))
                    (if (i32.eqz (i32.load8_u (local.get $args)))
                        (then (call $read_key (i32.const 133) (i32.const 4))))
                    (i32.store (local.get $out) (i32.const 0x010000a2))
                    (if (call $context (i32.add (local.get $out) (i32.const 4)) (i32.const 124) (local.get $len))
                        (then unreachable))
                    (i32.store (local.get $len) (i32.add (i32.load (local.get $len)) (i32.const 4)))
                    (if (i32.eq (i32.load8_u (local.get $args)) (i32.const 5))
                        (then
                            (i64.store (i32.const 1024) (i64.const 0))
                            (i64.store (i32.const 1032) (i64.const 0))
                            (i32.store (i32.const 1040) (i32.const 1))
                            (i64.store (i32.const 1056) (i64.const 0))
                            (i32.store16 (i32.const 1064) (i32.const 0))
                            (i64.store (i32.const 1048) (i64.const 2200000000))
                            (return (call $poll (i32.const 1024) (i32.const 1152) (i32.const 1) (i32.const 1200)))))
                    i32.const 0)
                (func (export "tf_auth__save") (param $args i32) (param i32) (result i32)
                    (if (call $context (i32.const 1024) (i32.const 128) (i32.const 512)) (then unreachable))
                    (if (i32.ne (i32.load8_u (i32.add (i32.const 1023) (i32.load (i32.const 512)))) (i32.const 2))
                        (then unreachable))
                    (i32.load8_u (local.get $args))))"#;
            check::stamp(&wat::parse_str(wat).unwrap()).unwrap()
        }),
        client_wasm_bytes: &[],
        client_fns_cbor: &[],
        server_fns_cbor: b"\xa5\x00\x64save\x01\x00\x02\x01\x03\x18\x80\x04\xf5",
        skill_md: "",
        description_md: "",
        blocks_json: "",
        migrations: &[],
        flows: &[],
        i18n: &[],
    })
}

#[cfg(test)]
pub(crate) fn client_fixture(root: &std::path::Path) -> (DbPool, [LocalBundle; 2]) {
    static WASM: OnceLock<Vec<u8>> = OnceLock::new();
    static CLIENT: OnceLock<BundledAddon> = OnceLock::new();
    let client = CLIENT.get_or_init(|| BundledAddon {
        id: "notes",
        name: "Notes",
        manifest_toml:
            "[addon]\nid='notes'\nname='Notes'\nversion='1.0.0'\n[client]\nmax_memory_mb=8",
        client_wasm_bytes: WASM.get_or_init(|| {
            let wat = include_str!("../../addon-wasm-check/tests/client.wat");
            check::stamp(&wat::parse_str(wat).unwrap()).unwrap()
        }),
        ..*server_fixture()
    });
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&conn).unwrap();
    let packages = [client, server_fixture()].map(|addon| {
        let package = LocalBundle::new(addon, root.into()).unwrap();
        conn.execute(
            "INSERT INTO addons (addon_id, name, version, package_id, package_version,
             is_enabled, installed_bundle_hash, manifest_json)
             VALUES (?1, ?1, '1.0.0', ?1, '1.0.0', 1, '', ?2)",
            rusqlite::params![
                package.id,
                addon
                    .manifest_toml
                    .replace("max_memory_mb=8", "max_memory_mb=64")
            ],
        )
        .unwrap();
        package
    });
    (
        std::sync::Arc::new(crate::db::Db::from_connection(conn)),
        packages,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shipped package's install steps must be runnable and readable: its
    /// hooks carry `install_step`, and every i18n key the wizard will look up is
    /// present in all five locales (a missing one would render the raw key).
    #[test]
    fn every_native_package_with_install_steps_has_a_hook_and_translations() {
        let locales: Vec<(String, serde_json::Value)> = ["pl", "en", "de", "es", "fr"]
            .iter()
            .map(|l| {
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("www/i18n")
                    .join(format!("{l}.json"));
                let text = std::fs::read_to_string(&path).expect("locale file");
                (
                    l.to_string(),
                    serde_json::from_str(&text).expect("locale json"),
                )
            })
            .collect();
        let has_key = |root: &serde_json::Value, key: &str| {
            key.split('.')
                .try_fold(root, |node, part| node.get(part))
                .is_some_and(|v| v.is_string())
        };
        for hooks in crate::addon::native_apps::REGISTRY {
            let name = hooks.package_id;
            let manifest =
                crate::addon::lifecycle::parse_manifest_toml(hooks.manifest).expect("manifest");
            if manifest.install_steps.is_empty() {
                continue;
            }
            assert!(
                hooks.install_step.is_some(),
                "'{name}' declares install steps without a hook"
            );
            for step in &manifest.install_steps {
                let keys = std::iter::once(&step.title_key)
                    .chain(step.description_key.iter())
                    .chain(step.fields.iter().flat_map(|f| {
                        std::iter::once(&f.label_key).chain(f.options.iter().map(|o| &o.label_key))
                    }));
                for key in keys {
                    for (locale, root) in &locales {
                        assert!(
                            has_key(root, key),
                            "'{name}' step '{}': key '{key}' missing in {locale}",
                            step.id
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn instance_id_shape_guard() {
        // Real instance ids (base-<8hex>) - must be recognized as instances.
        assert!(looks_like_instance_id("eureka-a1b2c3d4"));
        assert!(looks_like_instance_id("company-lookup-0f0f0f0f"));
        // Bundled package ids - must NOT look like instances (never pruned-wrong).
        assert!(!looks_like_instance_id("eureka"));
        assert!(!looks_like_instance_id("company-lookup"));
        assert!(!looks_like_instance_id("deep-research"));
        assert!(!looks_like_instance_id("embeddings-chunker"));
        // Edge: 7 or 9 hex, non-hex tail, empty base.
        assert!(!looks_like_instance_id("x-a1b2c3d"));
        assert!(!looks_like_instance_id("x-a1b2c3d4e"));
        assert!(!looks_like_instance_id("x-zzzzzzzz"));
        assert!(!looks_like_instance_id("-a1b2c3d4"));
    }

    #[test]
    fn test_parse_new_format_manifest() {
        let manifest = r#"
[addon]
id = "teams"
name = "Microsoft Teams"
version = "0.1.0"
"#;
        let (id, version) = parse_addon_id_and_version(manifest).unwrap();
        assert_eq!(id, "teams");
        assert_eq!(version, "0.1.0");
    }

    #[test]
    fn test_parse_old_format_manifest() {
        let manifest = r#"
addon_id = "old-addon"
version = "1.2.3"
display_name = "Old Addon"
"#;
        let (id, version) = parse_addon_id_and_version(manifest).unwrap();
        assert_eq!(id, "old-addon");
        assert_eq!(version, "1.2.3");
    }

    #[test]
    fn test_parse_invalid_manifest_fails() {
        let manifest = "[addon]\nname = \"no-id\"";
        assert!(parse_addon_id_and_version(manifest).is_err());
    }

    #[test]
    fn test_bundle_hash_changes_when_manifest_changes() {
        let addon_a = BundledAddon {
            id: "outlook",
            name: "Microsoft Outlook",
            client_wasm_bytes: &[],
            client_fns_cbor: &[],
            server_fns_cbor: &[],
            wasm_bytes: &[1, 2, 3],
            manifest_toml: "[addon]\nid=\"outlook\"\nversion=\"0.1.0\"\n",
            skill_md: "",
            description_md: "",
            blocks_json: "",
            migrations: &[],
            flows: &[],
            i18n: &[],
        };
        let addon_b = BundledAddon {
            id: "outlook",
            name: "Microsoft Outlook",
            client_wasm_bytes: &[],
            client_fns_cbor: &[],
            server_fns_cbor: &[],
            wasm_bytes: &[1, 2, 3],
            manifest_toml: "[addon]\nid=\"outlook\"\nversion=\"0.1.1\"\n",
            skill_md: "",
            description_md: "",
            blocks_json: "",
            migrations: &[],
            flows: &[],
            i18n: &[],
        };

        assert_ne!(compute_bundle_hash(&addon_a), compute_bundle_hash(&addon_b));
    }

    #[test]
    fn bundle_approval_binds_both_modules_and_the_compiled_server() {
        let server = server_fixture();
        assert!(validate_executor(Some(server), server.wasm_bytes)
            .unwrap()
            .is_some());
        // A changed module may keep the full RPC ABI or drop it. Either way
        // the ordinary addon can run, but no server function can be bound.
        let mut modified = server.wasm_bytes.to_vec();
        modified.extend_from_slice(&[0, 2, 1, b'x']);
        let plain = check::stamp(&wat::parse_str("(module)").unwrap()).unwrap();
        for bytes in [modified, plain] {
            assert!(validate_executor(Some(server), &bytes).unwrap().is_none());
        }
        let changed = BundledAddon {
            client_wasm_bytes: b"changed",
            ..*server
        };
        let package = LocalBundle::new(server, PathBuf::new()).unwrap();
        assert!(package.require_approval("").is_err());
        assert!(package
            .require_approval(&compute_bundle_hash(&changed))
            .is_err());
        package
            .require_approval(&compute_bundle_hash(server))
            .unwrap();
    }

    #[test]
    fn test_bundle_hash_changes_when_migration_changes() {
        let addon_a = BundledAddon {
            id: "eureka",
            name: "Eureka MF",
            client_wasm_bytes: &[],
            client_fns_cbor: &[],
            server_fns_cbor: &[],
            wasm_bytes: &[1, 2, 3],
            manifest_toml: "[addon]\nid=\"eureka\"\nversion=\"1.0.0\"\n",
            skill_md: "",
            description_md: "",
            blocks_json: "",
            migrations: &[("001_init.sql", "CREATE TABLE eureka_entries (id INTEGER);")],
            flows: &[],
            i18n: &[],
        };
        let addon_b = BundledAddon {
            id: "eureka",
            name: "Eureka MF",
            client_wasm_bytes: &[],
            client_fns_cbor: &[],
            server_fns_cbor: &[],
            wasm_bytes: &[1, 2, 3],
            manifest_toml: "[addon]\nid=\"eureka\"\nversion=\"1.0.0\"\n",
            skill_md: "",
            description_md: "",
            blocks_json: "",
            migrations: &[(
                "001_init.sql",
                "CREATE TABLE eureka_entries (id INTEGER PRIMARY KEY);",
            )],
            flows: &[],
            i18n: &[],
        };

        assert_ne!(compute_bundle_hash(&addon_a), compute_bundle_hash(&addon_b));
    }

    #[test]
    fn test_bundle_hash_changes_when_a_translation_changes() {
        let addon = |i18n: &'static [(&'static str, &'static str)]| BundledAddon {
            id: "notes",
            name: "Notatki",
            client_wasm_bytes: &[],
            client_fns_cbor: &[],
            server_fns_cbor: &[],
            wasm_bytes: &[1, 2, 3],
            manifest_toml: "[addon]\nid=\"notes\"\nversion=\"1.0.0\"\n",
            skill_md: "",
            description_md: "",
            blocks_json: "",
            migrations: &[],
            flows: &[],
            i18n,
        };
        let without = compute_bundle_hash(&addon(&[]));
        let en = compute_bundle_hash(&addon(&[("en.json", r#"{"a": "Notes"}"#)]));
        let en_changed = compute_bundle_hash(&addon(&[("en.json", r#"{"a": "Notebook"}"#)]));
        assert_ne!(without, en);
        assert_ne!(en, en_changed, "an edited text needs a new approval");
        // A table is told apart from a migration or flow of the same name.
        let as_flow = BundledAddon {
            flows: &[("en.json", r#"{"a": "Notes"}"#)],
            ..addon(&[])
        };
        assert_ne!(compute_bundle_hash(&as_flow), en);
    }

    #[test]
    #[cfg_attr(
        fast_build,
        ignore = "TENTAFLOW_FAST_BUILD=1 leaves BUNDLED_ADDONS empty"
    )]
    fn test_eureka_bundle_contains_sql_migrations() {
        let eureka = BUNDLED_ADDONS
            .iter()
            .find(|addon| addon.id == "eureka")
            .expect("eureka bundled addon");

        assert!(eureka
            .migrations
            .iter()
            .any(|(name, sql)| *name == "001_init.sql" && sql.contains("eureka_sync_state")));
        assert!(eureka
            .migrations
            .iter()
            .any(|(name, sql)| *name == "002_fetch_status.sql"
                && sql.contains("eureka_fetch_status")));
    }

    #[test]
    fn test_bundled_addons_constant_exists() {
        // Sprawdz ze stala BUNDLED_ADDONS jest dostepna
        let _ = BUNDLED_ADDONS.len();
    }

    /// Every bundled manifest parses cleanly in the canonical format and
    /// declares at least one permission with a valid risk level and non-empty
    /// display name. Guards against manifests drifting from the format.
    #[test]
    #[cfg_attr(
        fast_build,
        ignore = "TENTAFLOW_FAST_BUILD=1 leaves BUNDLED_ADDONS empty"
    )]
    fn bundled_manifests_use_canonical_format() {
        use crate::addon::lifecycle::parse_manifest_toml;

        const VALID_RISK: &[&str] = &["low", "medium", "high", "critical"];

        assert!(!BUNDLED_ADDONS.is_empty(), "no bundled addons to validate");

        for addon in BUNDLED_ADDONS {
            let manifest = parse_manifest_toml(addon.manifest_toml)
                .unwrap_or_else(|e| panic!("manifest parse failed for '{}': {}", addon.id, e));
            assert_eq!(addon.id, manifest.addon_id);
            assert_eq!(
                addon.name, manifest.display_name,
                "catalog name of {}",
                addon.id
            );

            assert!(
                !manifest.declared_permissions.is_empty(),
                "addon '{}' declares no permissions",
                manifest.addon_id
            );

            for perm in &manifest.declared_permissions {
                assert!(
                    !perm.id.is_empty(),
                    "addon '{}' has empty permission id",
                    manifest.addon_id
                );
                assert!(
                    !perm.display_name.is_empty(),
                    "addon '{}' permission '{}' has empty display_name",
                    manifest.addon_id,
                    perm.id
                );
                assert!(
                    VALID_RISK.contains(&perm.risk.as_str()),
                    "addon '{}' permission '{}' has invalid risk '{}'",
                    manifest.addon_id,
                    perm.id,
                    perm.risk
                );
            }
        }
    }
}
