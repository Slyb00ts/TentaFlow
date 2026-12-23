// =============================================================================
// Plik: modules/catalog/manifest-store.js
// Opis: Store manifestu silnikow AI - ladowany asynchronicznie z
//       /js/generated/services-manifest.js (ESM, produkt build.rs).
//       Udostepnia filtrowanie per kategoria oraz kompatybilnosc z host OS.
// =============================================================================

const CATEGORY_ORDER = [
  'llm', 'stt', 'tts', 'embeddings', 'reranker', 'vision',
  'image-gen', 'video-gen', 'music-gen', 'model-3d-gen',
  'agents', 'tools', 'training',
];

let services = [];
let schemaVersion = null;
let loaded = false;
let loadPromise = null;

/// Idempotentny loader manifestu. Zwraca true przy sukcesie, false przy bledzie
/// (fallback na pusty manifest).
export async function init() {
  if (loaded) return true;
  if (loadPromise) return loadPromise;

  loadPromise = import('/js/generated/services-manifest.js')
    .then((mod) => {
      services = Array.isArray(mod.SERVICES) ? mod.SERVICES : [];
      schemaVersion = mod.SCHEMA_VERSION || null;
      loaded = true;
      return true;
    })
    .catch((err) => {
      console.error('[manifest-store] load failed:', err);
      services = [];
      loaded = true;
      return false;
    });

  return loadPromise;
}

export function isLoaded() {
  return loaded;
}

export function all() {
  return services.slice();
}

export function getSchemaVersion() {
  return schemaVersion;
}

export function byId(engineId) {
  return services.find((s) => s?.engine?.id === engineId) || null;
}

export function byCategory(category) {
  return services.filter((s) => s?.engine?.category === category);
}

export function resourceKind(service) {
  const raw = String(service?.engine?.resource_kind || 'ai').toLowerCase();
  return raw === 'infra' ? 'infra' : 'ai';
}

/// Provider/vendor zakladki katalogu. Brak = "tentaflow" (domyslna zakladka).
export function providerOf(service) {
  const p = String(service?.engine?.provider || 'tentaflow').toLowerCase();
  return p || 'tentaflow';
}

function normalizeSection(section) {
  if (!section || typeof section !== 'object') return null;
  const platforms = Array.isArray(section.platforms)
    ? section.platforms.map((p) => String(p).toLowerCase())
    : [];
  return Object.assign({}, section, { platforms });
}

/// Zwraca `{ docker, native, external }` z `platforms: string[]` dla each sekcji.
export function deploySections(service) {
  if (!service?.deploy) return { docker: null, native: null, external: null };
  const d = service.deploy;
  return {
    docker: normalizeSection(d.docker),
    native: normalizeSection(d.native),
    external: normalizeSection(d.external),
  };
}

/// Tri-state DGX Spark gate. `engine.dgx_spark === true` = silnik dziala
/// TYLKO na Sparku (vllm-spark); `false` = silnik NIE dziala na Sparku
/// (PyPI vllm/torch wheels sm_120 max - crash na sm_121); brak/null = brak
/// ograniczenia. `host.isDgxSpark` przychodzi z catalog.js jako derivative
/// z gpuNames + os.
function dgxSparkOk(service, host) {
  const want = service?.engine?.dgx_spark;
  if (want === true) return host?.isDgxSpark === true;
  if (want === false) return host?.isDgxSpark !== true;
  return true;
}

/// Silnik obsluguje multi-node tensor-parallel deploy na klaster. Czyta flage
/// `engine.cluster_capable` z manifestu (te sama sciezke co inne flagi engine).
export function isClusterCapable(service) {
  return service?.engine?.cluster_capable === true;
}

/// Runtime istniejacy wylacznie pod wlasne presety modeli - katalog chowa jego
/// kafelek z sekcji silnikow, kafelki modeli zostaja.
export function isPresetOnly(service) {
  return service?.engine?.preset_only === true;
}

/// `[engine] lifecycle = "on-demand"` - silnik nie trzyma dlugozyjacego procesu,
/// instancje powstaja per zadanie. Dla takiego serwisu brak procesu to stan
/// normalny, a nie awaria, wiec UI nie moze go pokazywac jako "zatrzymany".
export function isOnDemand(service) {
  return String(service?.engine?.lifecycle || '').toLowerCase() === 'on-demand';
}

/// A managed-CLI coding agent (codex/claude-code/grok-build/muse-code) is never
/// deployed as a `services` row - it runs through a provider account and an
/// on-demand bridge instead. Catalog must open the "Konta agentów" screen for
/// this tile, never the deploy wizard (server refuses the deploy anyway).
export function isManagedCliAgent(service) {
  return service?.engine?.category === 'agents'
    && service?.deploy?.native?.runtime === 'managed-cli';
}

/// A preset that names a card class (`requires_gpu`) fits a host that reports
/// such a card. `host.gpuClasses` comes from the node's own detection; a
/// cluster reports the classes every member has. A preset that names none fits
/// wherever its engine does.
export function presetFitsHost(preset, host) {
  const want = preset?.requires_gpu;
  if (!want) return true;
  return Array.isArray(host?.gpuClasses) && host.gpuClasses.includes(want);
}

export function isEngineCompatible(service, hostOs, host) {
  if (!service) return false;
  // Cluster target ma os=null (heterogeniczne wezly) - nie filtrujemy po OS,
  // pokazujemy wylacznie silniki cluster-capable (multi-node tensor-parallel).
  // Bramka Sparka obowiazuje TAK SAMO jak dla pojedynczego noda: klaster ze
  // Sparkow nie moze proponowac silnika oznaczonego `dgx_spark = false`
  // (kola PyPI maja sm_120 max i wywalaja sie na sm_121).
  if (host?.kind === 'cluster') return isClusterCapable(service) && dgxSparkOk(service, host);
  if (!hostOs) return false;
  const os = String(hostOs).toLowerCase();
  const sec = deploySections(service);
  if (!dgxSparkOk(service, host)) return false;
  return [sec.docker, sec.native, sec.external].some((s) => s && s.platforms.includes(os));
}

/// Podzbior `['docker', 'native', 'external']` dostepnych dla hostu.
export function availableDeployMethods(service, hostOs, host) {
  const sec = deploySections(service);
  const os = String(hostOs || '').toLowerCase();
  const out = [];
  if (!dgxSparkOk(service, host)) return out;
  if (sec.docker && sec.docker.platforms.includes(os)) out.push('docker');
  if (sec.native && sec.native.platforms.includes(os)) out.push('native');
  if (sec.external && sec.external.platforms.includes(os)) out.push('external');
  return out;
}

export function compatibleForHost(hostOs, host) {
  return services.filter((s) => isEngineCompatible(s, hostOs, host));
}

/// Lista kategorii z >=1 silnikiem - auto-hide pustych.
export function nonEmptyCategories() {
  const present = new Set();
  services.forEach((s) => {
    if (s?.engine?.category) present.add(s.engine.category);
  });
  return CATEGORY_ORDER.filter((c) => present.has(c));
}

/// Lista presetow modeli dla engine - obsluguje oba warianty schematu.
export function modelPresets(service) {
  if (!service) return [];
  if (Array.isArray(service.model_presets)) return service.model_presets;
  if (Array.isArray(service.model_preset)) return service.model_preset;
  return [];
}

/// The name of the model deployed from the preset with exactly this id. An id
/// that engines give different names names none of them.
export function presetName(id) {
  const presets = services.flatMap((service) => modelPresets(service)).filter((preset) => preset.id === id);
  const names = new Set(presets.map((preset) => preset.display_name));
  return names.size === 1 ? presets[0].display_name : undefined;
}
